# Running parallel mobile tests

## Per-device performance in Studio

Open **More → Performance** on a phone or select it and press **P**. Studio keeps up to three minutes of readings for the selected session in memory. It waits two seconds between requests, stops polling when the tab is hidden and clears the history when you close the panel or change devices.

![Studio in dark mode showing live CPU, proportional memory and GPU helper readings for an x86Sim iPhone beside an Android emulator](assets/screenshots/studio-performance-dark.png)

- **CPU** counts one fully occupied logical core as 100%. The first reading for an emulator can be blank while Studio establishes a baseline.
- **Memory** measures the phone's cost on the host. Linux uses proportional set size (PSS), which divides shared pages between processes. If access to mappings is restricted, Studio can use resident set size (RSS). Windows uses the working set. RSS and working sets count shared pages in full, so adding them can overstate physical memory use.
- **GPU helper** shows host memory used by x86Sim's rendering service. It excludes video memory. Several phones can share this service. Count it once when estimating the total. The panel reports unknown sharing when the engine cannot identify all users.

Studio measures the process tree of Android emulators and disposable vPhone workers it starts on Linux or Windows. For x86Sim it reads the engine's device list, which takes at least one second and can cache memory readings. On Linux, if the engine cannot read memory across user namespaces, Studio can identify the phone by its launch bootstrap path and measure the matching process tree from the host. A missing measurement appears as a dash. Attached phones, remote Appium sessions and other backends without a supported host measurement show an unavailable state.

The authenticated `POST /profile` endpoint accepts only `{"target":"pixel-1"}` with the active device's target name. Results identify the session and contain aggregate counters. Polling does not renew the device's idle timer or take its action lock.

## Live Studio recordings

The [38-second demo](assets/demo/mobile-runner-showcase.mp4) combines three live Studio recordings on a Linux host with an NVIDIA T4. Devin sent device actions through MCP to an Android 15 emulator running [Runner Browser](docs/GUIDE.md#browse-the-web-on-a-test-emulator) and an x86Sim iPhone running Safari. A scripted pointer operated **Take over**, **Hand back** and **Performance** in Studio.

The iPhone stopped updating during the Google search. We restarted x86Sim and opened the Google results URL before the second take. The edit cuts waiting time and skips brief blank preview frames while keeping gestures at their original speed.

In a [separate counter test](assets/demo/studio-counter.mp4), the agent sent ten taps per device. The first four rounds alternated between devices and the last six ran in parallel. Each tap was sent once. The agent verified all twenty expected counts through accessibility. The preview measurement ends on the browser animation frame after the updated count appears in the decoded image. Studio requested previews up to four times per second.

| Device | Median tap to verified count | Median tap to Studio preview | Slowest preview |
| --- | ---: | ---: | ---: |
| Android | 287 ms | 680 ms | 836 ms |
| iPhone | 587 ms | 1,431 ms | 5,028 ms |

These are [individual observations from one run](assets/demo/studio-counter.json). The timings exclude model inference and apply to this counter app and host.

## One Android and one iPhone on the same host

Use `start_pair` with a prepared AVD and a prepared vphone VM on Windows/Linux or an Xcode Simulator on macOS. See [the setup and examples](docs/GUIDE.md#one-computer-two-local-devices). Local Android units use ADB shell v2 after a successful read-only probe when a loopback server is available. The [ADB service protocol](https://android.googlesource.com/platform/packages/modules/adb/+/HEAD/docs/dev/services.md) allows direct requests from Rust. Set `MOBILE_ANDROID_ADB_DIRECT=0` for the SDK client. Set `MOBILE_ANDROID_LOG` to an appendable file to capture emulator diagnostics without mixing them into MCP.

The [structured observations in Playwright MCP](https://github.com/microsoft/playwright-mcp) and [batch commands in Mobile MCP](https://github.com/mobile-next/mobile-mcp) informed the compact page returned by `snapshot` and the optional final observation in `run_matrix`. Snapshot tags describe a projected page. Changes outside it need a different offset or a full screenshot. This saves agent traffic while still reading live device state. The [guest UI API](https://github.com/Lakr233/vphone-cli/blob/main/VPhoneDaemon/Daemon/GuestAPIInputMethods.swift) runs label waits on compatible guests. Preserve the requested iOS display size for layout tests. Use `MOBILE_VPHONE_ALIGN32=1` only if a wider aligned framebuffer is acceptable on a small profile.

Local [XCUITest sessions](https://appium.github.io/appium-xcuitest-driver/latest/guides/parallel-tests/) share one process and use separate WDA and MJPEG ports. Set `MOBILE_APPIUM_BIN` for a custom Appium executable. Set `MOBILE_APPIUM_PREDICATES=0` to force XML matching. Otherwise, a native predicate checks visibility before the runner falls back to XML for unsupported selectors.

If a local Appium server starts slowly, set `MOBILE_APPIUM_LOG` to a private, writable file for server diagnostics. Keep logs local, as they can include session identifiers and test data. The runner polls server readiness for up to 150 seconds and stops polling as soon as the server is ready.

If you already compiled WebDriverAgentRunner for the simulator with `xcodebuild build-for-testing`, set `MOBILE_WDA_PREBUILT` to its DerivedData directory. This skips the compilation step. One local session at a time can lease that directory. Leave the variable unset for independent per-device builds.

On a dedicated Mac CI runner with an already booted simulator, set `MOBILE_IOS_HEADLESS=1` to avoid a second boot just to show a window. Leave it unset when sharing a desktop. The [XCUITest driver](https://appium.github.io/appium-xcuitest-driver/latest/reference/capabilities/) can close other Simulator windows in this mode.

On slow Mac hosts, set `MOBILE_IOS_SIMCTL_LAUNCH=1` for local Xcode sessions with a specific simulator UUID. Mobile Runner then uses [Apple's simctl](https://developer.apple.com/documentation/xcode/xcode-command-line-tool-reference) to launch the bundle once. Appium still handles installation, accessibility, input, assertions and screenshots. Always follow launch with `wait_for` on an expected UI label. A successful process launch does not prove that the app is ready. This option never applies to `connect_ios` sessions.

On an iOS 17+ simulator, set `MOBILE_WDA_INSTALL=1` together with `MOBILE_WDA_PREBUILT` to ask XCUITest to [install and launch the prebuilt runner directly](https://appium.github.io/appium-xcuitest-driver/latest/guides/run-preinstalled-wda/). This avoids a second xcodebuild process during simulator startup. Use a simulator build matching your runtime.

For a combined test on a small Mac, run `tests/ios_simulator.py` with `--pair-android` and `IOS_TEST_PREBOOT=1`. With the two settings above, the script installs WebDriverAgent during simulator preparation, then shuts down that simulator before Android's first boot. It sets `MOBILE_WDA_INSTALLED_UDID` for the MCP child to skip reinstalling the same runner on that specific simulator. A different or implicit simulator still gets a fresh installation. The Android emulator can pause while Appium connects and resumes for the parallel scenario.

If Android leaves too little memory for WebDriverAgent to launch, set `IOS_TEST_FIRST=1` for this test. It keeps the prepared simulator running and opens the Xcode session before starting the read-only Android instance. The Intel CI job first installs and verifies the APK in a disposable Quick Boot template. With `IOS_TEST_ANDROID_PREINSTALLED=1`, the test launches the iOS app before restoring the Android copy with one vCPU. It then launches the Android app and requires both sessions to run the same `Count 0` check, single tap and `Count 1` check together in one `run_matrix`.

Managed Android emulators allow 15 seconds for normal ADB commands and 45 seconds for the `am start -W` activity launch report. A newly installed app can draw its first screen while Android is still preparing that report. A longer deadline does not delay a fast reply. An explicit `MOBILE_ANDROID_ADB_TIMEOUT_SECS` overrides both defaults (15–120 seconds). The Intel CI job uses 120. Attached devices keep their existing 15-second ADB command timeout.

The Windows pair test checks Android's package manager before installing the APK. It still pauses iOS during Android setup, verifies the initial Android counter screen and waits for a live iOS service after resuming. Historical timings below include a fixed 26-second delay before installation. Compare the time from boot completion to verified UI and keep failed trials in the results.

### Windows memory usage with multiple devices

These are individual counter runs on an Intel Core 7 350 PC with 16 GB of RAM,
Intel Graphics and WHPX. Each Android 15 copy used one vCPU and a 432 × 768
display. Windows memory samples include other applications on the host.

| Devices | Guest RAM per device | Lowest available host RAM | Outcome |
| --- | --- | ---: | --- |
| One iPhone 16 and one Android 15 | 4 GiB and 1,536 MiB | 334 MiB | Both counters advanced in one tap each. The run took 351 seconds including shutdown. |
| Three Android 15 copies | 1,536 MiB | 1,512 MiB | All nine screen checks passed in 209 seconds including shutdown. |
| Four Android 15 copies | 1,536 MiB | 625 MiB | All four booted. The fourth app timed out before confirming its initial value. |
| Four Android 15 copies | 1,024 MiB | 1,909 MiB | All four booted. An unresponsive Digital Wellbeing dialog interrupted the test. |

For the [paired test](docs/GUIDE.md#run-the-same-test-on-android-and-iphone),
vphone-windows 0.5.34 ran iOS 27.0.1 with two vCPUs and a 20 Hz display.
The test paused the iPhone during Android startup and verified the guest
service after resume. A separate run with `MOBILE_VPHONE_TB_SIZE=1536`
also passed but left only 155 MiB available at the lowest sample.
Reducing the translation cache did not demonstrate a physical memory saving.

For the Android-only run, start three read-only copies of the same prepared
AVD one at a time. Disable Quick Boot and Vulkan, use host graphics, set
`MOBILE_IDLE_PAUSE_SECS=0` and install the counter in batches of two.
Check the three displays at each step. The initial values should be
`0/0/0`, then `1/0/0` after tapping the first device, then `1/1/1` after
tapping the other two. Stop the copies after the final check.

Leave more headroom for heavier workloads. These runs did not test two
simultaneous iPhones. Android API 37 and newer also require more guest memory.
On an older Android 7 x86 image, three software-emulated instances completed
60 screenshots with 4.37 GiB of combined proportional memory at the end.
That test measured screenshots only.

### Android on Windows with WHPX

On one Intel Core 7 350 PC with 16 GB RAM, WHPX and Intel Graphics, the Android 15 Pixel AVD ran at 1080 × 1920 with 2 vCPUs, 2048 MiB RAM and the host GPU. An agent waited for the current count, tapped the matching button, waited for the next count and read the resulting page. Median times were **10,462.8 ms** with four separate MCP requests and **4,836.0 ms** in one `run_matrix`. Both used the same release binary and running emulator. All 14 increments were checked. Each mode had one warm-up and six timed samples in balanced order. This measures the test sequence on a small app, excluding boot and installation.

On a stable screen the matrix reads two Android UI hierarchies instead of four. It uses the first match for the immediately following tap on the same label, then returns the final match as the snapshot. No state persists across requests. Polling, animations and additional actions can require more reads.

Build the counter APK and use `MOBILE_ANDROID_ACCEL=on`, `MOBILE_ANDROID_GPU=host` and `MOBILE_ANDROID_RAM_MB=2048` on a compatible machine. Run:

```powershell
python -B tests/benchmark_counter.py target/release/mobile-runner.exe MobileRunner artifacts/counter.apk
```

### Measuring Android 17 and 18 startup on Windows

On the same PC, two Google APIs x86-64 Pixel templates used 16 KiB memory pages, two vCPUs, 4096 MiB RAM and the Intel GPU at 1080 × 1920. Each was saved once at its empty home screen with [Quick Boot](docs/GUIDE.md#reuse-a-clean-android-startup). The benchmark started a new runner and a read-only copy for every trial. The first interval ends when `start_android` returns. The second includes that time, APK installation, launch, the initial Count 0 check, one tap and the verified Count 1 snapshot. Neither interval includes shutdown or template preparation.

| SDK image | Three startup times | Median startup | Median through Count 1 |
|---|---|---:|---:|
| Android 17 QPR2, 37.2 revision 7 | 10.469, 3.558, 3.948 s | 3.948 s | 19.018 s |
| Android 18 Beta 1, 38.0-beta1 revision 1 | 4.397, 4.530, 3.941 s | 4.397 s | 16.109 s |

Before the restored home screen check, the same saved profiles took 34.30 and 33.52 s for QPR2 and 34.69 and 33.76 s for the beta to become ready. Cold boots can take substantially longer. These small samples on one machine do not rank the two releases.

To reproduce, build the counter APK, prepare the two profiles and use the same release binary and emulator settings. Check the emulator log to confirm that the snapshot loaded. The beta reports SDK 37 to apps even though its package version is 38.0-beta1. The benchmark records both fields.

```powershell
$env:MOBILE_ANDROID_ACCEL = 'on'
$env:MOBILE_ANDROID_GPU = 'host'
$env:MOBILE_ANDROID_UI_APK = '0'
$env:MOBILE_ANDROID_QUICKBOOT = '1'
$env:MOBILE_ANDROID_LOG = "$PWD/android-boot.log"
python -B tests/benchmark_counter.py target/release/mobile-runner.exe MobileRunner17QPR2 artifacts/counter.apk --starts 3
python -B tests/benchmark_counter.py target/release/mobile-runner.exe MobileRunner18Beta1 artifacts/counter.apk --starts 3
```

Keep the standard reader for these recent images. On the [three application test](examples/real-android-apps.json), the experimental reader missed the first letters of a note on QPR2 and timed out waiting for the calculator history on the beta. With standard reads, both images passed all 49 steps and four screenshot checks.

### Waiting for Android controls during transitions

The [public app scenario](examples/real-android-apps.json) requests a clickable target and 300–500 ms of stable bounds at nine transition points. Each following tap uses the confirmed hierarchy once. A failed check ends that target's test before the tap. See [the wait options](docs/GUIDE.md#wait-for-an-android-button-to-settle).

On the Windows Intel Core 7 350 PC, a cold Android 15 Pixel run with ordinary visibility checks passed Calculator and Notes, then timed out waiting for the AnkiDroid menu button. The failure screenshot still showed the onboarding page. The following runs kept the 1080 × 1920 display, WHPX, host graphics, two vCPUs, 2,048 MiB guest RAM, ADB input and a read-only AVD. Each time includes startup, installation of all three apps, the 49-step scenario, four screenshots and shutdown.

| UI reader with readiness checks | Elapsed time | Result |
| --- | ---: | --- |
| Instrumentation | 101.58 s | All checks passed |
| Instrumentation, cold repeat | 97.64 s | All checks passed |
| Standard UIAutomator | 198.15 s | All checks passed |

These are individual measurements of the earlier 49-step version of the public app scenario. Reader overhead, app startup and host load all contribute. The runs do not establish the cause of the earlier timeout or a success rate.

A subsequent screenshot captured the last note while the window was still moving. Another run saved a title without its first character. The 55-step scenario now checks the two-digit operand before multiplication, checks input focus before each text entry, confirms titles before submitting and waits for stable label bounds before each screenshot. The [optional checker](tests/public_apps.py) validates UI labels and checks the image dimensions, opacity and toolbar colors after the run.

On one failed Calculator launch, the final screen showed 2 × 7 instead of 12 × 7. Six additional Android 15 launches with window tracing all accepted the first digit. In one trace Android reported launch completion at 2.34 s, and the first sample with the same activity in both the focused and top opaque window fields ended at 3.92 s. The trace shows that focus and rendering can become ready at different times. It does not prove which event caused the earlier failure. On Windows, owned API 35 and 36 emulators with the instrumentation reader now use the same bounded foreground check after launch as API 37. The check adds no delay to subsequent individual taps.

A further launch with that window check missed both digits. The Windows instrumentation profile on API 35 and 36 now also holds ADB taps for 55 ms. This adds a short dwell to each press and sends no extra taps. One run completed the 55 steps but returned an identical screen for three different apps. The graphics translator logged OpenGL errors and the screenshot checker rejected the run. With Intel host graphics and the emulator's Vulkan feature disabled, two cold runs completed all 55 steps and passed the four screenshot checks in 107.55 s and 113.31 s. This sample is too small to isolate the effect of Vulkan. Apps requiring Vulkan need a separate graphics profile.

To reproduce the last two runs, follow the [reader setup](docs/GUIDE.md#speed-up-ui-reads-on-disposable-android-emulators) and use Python 3.10+ with Pillow. In PowerShell, use a clean, light-theme English Android 15 Pixel AVD named `MobileRunner`. Review the releases in `tests/fetch_public_apks.py` before downloading the apps.

```powershell
python -B tests/fetch_public_apks.py
if ($LASTEXITCODE) { throw 'APK verification failed' }
$env:MOBILE_ANDROID_ACCEL = 'on'
$env:MOBILE_ANDROID_RAM_MB = '2048'
$env:MOBILE_ANDROID_GPU = 'host'
$env:MOBILE_ANDROID_QUICKBOOT = '0'
$env:MOBILE_ANDROID_CONSOLE = '0'
$env:MOBILE_ANDROID_VULKAN = '0'
$env:MOBILE_ANDROID_UI_APK = (Resolve-Path artifacts/mobile-runner-ui.apk).Path
$out = 'artifacts/public-apps-' + (Get-Date -Format yyyyMMdd-HHmmss)
python -B tests/public_apps.py --runner target/release/mobile-runner.exe --out $out
```

### Keeping Android UI automation active

Inspired by [Appium's UIAutomator2 server](https://github.com/appium/appium-uiautomator2-server), the optional [reader](android-ui/Reader.java) keeps Android's [UiAutomation](https://developer.android.com/reference/android/app/UiAutomation) open between reads. Rust drives a single ADB socket per disposable guest. The reader has no input commands. It checks the peer UID, omits password text and requests the active window for every observation. An incomplete frame invalidates the connection. Stop the guest and restart if the reader disconnects.

On the Windows Intel PC, the same Rust executable and Pixel API 35 template gave the following medians. Each configuration used a fresh disposable guest, one warm-up per mode and six timed samples per mode. All 28 increments were verified.

| Observation method | Four MCP calls | One matrix |
|---|---:|---:|
| Stock UIAutomator dump | 10,531.3 ms | 5,272.0 ms |
| Resident test instrumentation | 286.0 ms | 178.3 ms |

Run the benchmark above twice, first with `MOBILE_ANDROID_UI_APK=0`, then with [the reader enabled](docs/GUIDE.md#speed-up-ui-reads-on-disposable-android-emulators). Both runs used a small foreground counter. The timed interval excludes boot, installation of the helper and APK, and app launch. Long, animated or frequently changing hierarchies can take longer. The reader waits briefly for accessibility events to settle. Use explicit assertions for the outcome of an interaction.

### Android and isim together on Windows

On the Windows PC above, the Android 15 AVD and isim 0.36.0 in Debian under WSL2 ran the [paired counter test](tests/isim.py). In one run, `start_pair` took 28.313 s including Android boot and the isim session initialization. Installation, launch, a single button press and the two state checks on both platforms together took 10.656 s. Both counters reached 1 and both PNGs passed integrity checks. The app process starts during `launch` for isim. Its independent UIKit implementation ran our Objective-C source compiled with LLVM 21. This result excludes Apple iOS, vphone and x86Sim.

### x86Sim discovery on WSL2

On one Windows host running x86Sim 0.13.2 in Debian under WSL2, an empty device inventory took a median 157.62 ms including process startup and shutdown with `sim_devices`. The corresponding `phones_list` operation took 1,201.63 ms. On an existing connection the respective medians were 1.73 and 1,045.98 ms. Each measurement used seven calls after a warmup. [The live report samples CPU for one second](https://github.com/x86sim/x86sim/blob/v0.13.2/tools/launcher/core/src/instance.rs#L424-L429). Studio uses the lighter inventory operation for selection. Startup still requests live state to determine who owns the phone. This measures the real server without an iOS runtime.

### Windows x64 release tests with local fixtures

| Workload | Reference | Current |
|---|---:|---:|
| MCP tap, SDK adb 37.0.3 vs Rust socket to the same simulated ADB service | 41.168 ms | 0.853 ms |
| MCP source, same ADB service and minimal XML | 39.510 ms | 0.838 ms |
| vphone tap, 20 ms simulated latency per command, 90 ms touch hold | 3 QMP commands, 152.67 ms | 2 commands, 131.87 ms |
| Positive Appium wait, 1,003 simulated UI nodes, response body | 41,128 bytes | 63 bytes |
| 8 MiB upload to a writer accepting entire blocks | 1,024 writes | 32 writes |

ADB figures are the median of three run medians with three warmups and 30 operations per run. QMP figures compare commit `38d7668` with this branch over 20 taps after one warmup. These measurements isolate transport overhead. On a device, UIAutomator, guest scheduling, rendering and app initialization can dominate. The write count measures Rust calls, not throughput.

```bash
python3 -B tests/android_adb.py target/release/mobile-runner --benchmark
python3 -B tests/vphone.py target/release/mobile-runner --baseline /path/to/old/mobile-runner
python3 -B tests/appium.py target/release/mobile-runner
python3 -B tests/agents.py target/release/mobile-runner
cargo test --locked uploads_stream_in_large_bounded_writes -- --nocapture
```

## Choose a starting configuration

Use one Studio owner and a distinct target per device. A headless agent can also start the owner with `mobile-runner mcp --studio`. Its stderr then shows the Studio address and the path of `studio-url-<port>.txt` in the runner home, which holds the private URL. If that file cannot be kept private there, the line says why and no file is saved: set `MOBILE_RUNNER_HOME` to a private folder on a local disk. Each additional agent uses the configuration from Studio. Set emulator options on the owner before starting it. Use one controller per target when action order matters across agents.

For Android, prepare an AVD once, close it cleanly and request `read_only: true` on every worker. Changes to a worker's guest data are disposable. Start with two workers and the default GPU mode. Keep hardware acceleration enabled when available. Run `emulator -accel-check` from the SDK to inspect the host. A smaller test display can help if graphics are the bottleneck. Use native dimensions for pixel comparisons.

| Setting | Default | When to change it |
| --- | --- | --- |
| `MOBILE_MCP_WORKERS` | 4 | Set 1–8 per stdio client. More workers can overlap I/O on distinct targets. `run_matrix` has its own parallelism. |
| `MOBILE_ANDROID_BOOT_PARALLELISM` | 2 | Set 1 on hosts with large memory or CPU spikes at boot. This limits concurrent boots, not running guests. Studio runs at most eight boot workers and queues eight more starts. |
| `MOBILE_ANDROID_CORES`, `MOBILE_ANDROID_RAM_MB` | 2, 1024 | Increase RAM if the guest repeatedly restarts services or fails to draw. More vCPUs can increase host contention. |
| `MOBILE_ANDROID_GPU` | `auto` | Try `host` with a supported GPU, or `swiftshader` for software rendering. |
| `MOBILE_ANDROID_ACCEL` | SDK default | Set `on` to require acceleration. Explicit `off` requests slow software translation on compatible SDK images. It does not enable KVM. |
| `MOBILE_ANDROID_BOOT_TIMEOUT_SECS` | 180, or 480 with `off` | Override the per-guest startup deadline with 1–1800 seconds. A batch may take several waves. |
| `MOBILE_ANDROID_LCD_SCALE` | unset | Try `0.75` or `0.5` on SDKs supporting experimental `-lcd-scaling-factor`. Changes the guest screen, density and screenshot coordinates. Check the returned screen size before replaying pixel-based tests. |
| `MOBILE_ANDROID_QUICKBOOT` | 0 | Set 1 to let a writable template save a Quick Boot snapshot on clean stop. Then start read-only workers with the same settings. The SDK decides whether an existing snapshot is compatible. |
| `MOBILE_ANDROID_CONSOLE` | enabled | Set 0 to use shell input and captures. Owned local emulators can reuse one authenticated console connection. A lost acknowledgement never triggers a replay of a gesture. |
| `MOBILE_IDLE_PAUSE_SECS` | 20 | Set 0 for background tests that must keep running. Pausing saves CPU but retains guest memory. |

Android UI reads use one ADB shell command per dump. `wait_for` uses intervals of 100, 200, 400, then 500 ms. For short-lived labels, specify `poll_ms` (50–5000). A running UI dump may outlast the wait deadline. Prefer a screenshot for a quick visual check on slow guests.

Studio limits background previews to two at a time per tab, prioritizes input and skips hidden cards. Live mode keeps visible guests awake. The server scales raw QMP previews to the visible card and reports the native dimensions for gestures. PNGs from Android and Appium stay compressed. Explicit MCP screenshots always use the full guest frame.

For iOS, use one prepared disk or clone per VM. Stop the source VM before cloning. Rerun `setup ios` with old VMs shut down to install the managed launchers. Omit `port` in `boot_vphone` to select free ports starting at 4455. Keep the returned `endpoint` and `control` for reattachment. `stop` detaches from vphone and leaves the VM running. Avoid launching the same disk outside the managed launchers. On Linux, budget space in `/dev/shm` for the guests and captures. On Windows, `MOBILE_VPHONE_HEADLESS=1` skips the window and helper bar, including its initial setup, clock and unlock assistance. For Appium, assign each session its own `udid`, `wda_local_port` and `mjpeg_server_port`.

## Measurements

Linux x86-64, nine visible logical CPUs, about 9.7 GiB of host RAM, Rust 1.94 release builds. The Android SDK emulator was 37.3.10. Tests used x86 Android 7.0 (API 24), 360 × 640 at 160 dpi, SwiftShader, 2 vCPUs and 1024 MiB guest RAM per VM. The host had no KVM. These were short local tests. A current Play Store image, a complex app, a GPU or a busy host can materially change the numbers.

| Workload | Result |
| --- | --- |
| Two running Android emulators on Settings, same MCP connection, three warm-ups then 20 pairs of screenshots | Median time until both PNGs arrived fell from 22.29 ms on `5b7ef23` to 11.65 ms. All 20 pairs succeeded in each build. |
| Two read-only copies of one prepared AVD | Both ready within 75 s. A tap on A changed its counter to 1. B stayed at 0. Both PNGs and UI hierarchies matched. While paused, the two guests retained about 3.06 GiB PSS. |
| Three read-only copies, two concurrent boots, installation and launch of a small counter APK | 155 s until all three were ready. All 60 screenshots succeeded across 20 rounds. Per-request p50 was 10.13 ms and p95 was 15.86 ms. Runner and descendants used 4469.76 MiB PSS at the end, excluding Studio, the external ADB server and the test client. |
| Three separate `mcp --join` clients sharing one Studio, each on one read-only copy of the same AVD | All ready within 150 s. Parallel install, launch and wait took 19.41 s. After tapping A only, UI checks and screenshots showed 1, 0, 0. Studio and emulator PSS after interaction was 4656.68 MiB, excluding the three client processes and external ADB server. All sessions stopped and their temporary overlays were removed. |
| Four simulated Appium devices, 25 ms per tap, 20 rounds, median of three alternating runs | 38.19 → 151.01 calls/s, one → four simultaneous taps. This measures MCP scheduling with a local fixture. |
| Three diskless x86 QEMU guests, BIOS screen, 60 previews per size | Median payload about 35 KB at 720 × 400 and 10 KB at 256 × 142. Capture latency varied with load. No iOS image was used. |
| Eight continuously changing Android cards, simulated clock and no network delay | 368 → 80 automatic preview requests in 10 s. This counts requests, not CPU use. |

Two Android 10 x86 guests at 824 MiB each reached boot completion but showed timeouts and unstable rendering. UI hierarchy reads on the Android 7 software guests could still take several seconds. The screenshot timings do not predict app launch, interaction-to-render latency, or sustained frame rate. These Linux measurements exclude iOS and hardware acceleration. See the separate Windows measurements above.

## Reproduce the checks

From the repository root, build a release binary and use the same test host, devices, app and settings for both revisions. The Python scripts use the standard library. The Studio tests use Node's built-in test runner.

```bash
cargo build --release --locked
bin=target/release/mobile-runner
python3 tests/benchmark.py "$bin" --targets 4 --rounds 20 --delay-ms 25
python3 tests/benchmark.py "$bin" --serial emulator-5554 --serial emulator-5556 --warmup 3 --rounds 20
python3 tests/benchmark.py "$bin" --avd MobileRunner --targets 3 --rounds 20
```

The first command after the build uses a mock Appium server. The second attaches to two running test devices, reads screenshots and detaches. Check the serials first. The third boots disposable copies and stops them afterward. Add `--android-tool source` for XML, or `--apk app.apk --package your.package` for an installation and launch before capture. The script disables idle pause for the test. Its Linux PSS is a final snapshot of the runner and its visible descendants. It excludes already-running devices. The batch latency measures time until the last reply in a round.

To check app isolation, build the small offline counter with a JDK, zip and an Android SDK. Set `ANDROID_HOME` and adjust `COMPILE_SDK` and `BUILD_TOOLS` for your installed versions. The sample expects a prepared `MobileRunner` AVD. CLI setup steps run in sequence. The matrix installs, launches and checks the initial state on both copies concurrently. The final screenshots should show **Count 1** on A and **Count 0** on B.

```bash
COMPILE_SDK=24 BUILD_TOOLS=34.0.0 bash tests/counter/build.sh
target/release/mobile-runner run examples/android-counter.json
```

To test three independent MCP clients sharing one Studio, run the following after building the counter. Substitute the name of a stopped test AVD for `MobileRunner`. This starts three disposable guests, runs the same app scenario, checks the labels on all three devices and stops them. Inspect `artifacts/counter-a.png`, `counter-b.png` and `counter-c.png` for counts 1, 0 and 0 respectively. The Linux memory samples cover Studio and its descendants.

```bash
python3 -B tests/shared_studio.py target/release/mobile-runner MobileRunner
```

Additional checks use simulated SDK commands, fake launchers, a loopback Appium fixture, and optionally QEMU. The Linux launcher test needs Bash and flock. The Windows launcher test needs PowerShell.

```bash
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo test --release --locked preview_cost -- --ignored --nocapture
python3 tests/protocol.py target/release/mobile-runner
python3 -B tests/android.py target/release/mobile-runner
python3 tests/setup_launchers.py
node --test tests/studio.mjs
python3 tests/qmp.py target/release/mobile-runner  # optional, requires qemu-system-x86_64
```

## Detecting unusable Android frames

The Rust capture path checks the PNG stream and reconstructs just the alpha channel, one row at a time. If the console returns a broken frame it falls back to ADB. A corrupt or substantially transparent ADB capture gets one fresh read within the original timeout. The preceding action is never repeated. Persistent failures become screenshot errors. With matrix evidence, look at each target’s `evidence.screenshot_error` separately from its action outcome. Opaque black screens are valid Android content and need an app-specific assertion if unexpected.

To measure validation only, point `MOBILE_ANDROID_PNG_DIR` at a directory with `*/step-*.png` files from local test runs. Run `cargo test --locked --release android_png::tests::benchmark -- --ignored --nocapture`. The test reads each file once and measures three validations after warmup. File access, device capture and ADB transport are excluded.
