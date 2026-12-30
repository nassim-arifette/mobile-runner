<h1 align="center"><picture><img src="assets/brand/mark.svg" alt="" width="44" align="absmiddle" hspace="4"></picture>Mobile Runner</h1>

<p align="center">
  <strong>Run Android and iPhone side by side on one computer.</strong><br>
  Studio shows live screens in your browser. Test the same devices from the CLI or with an AI agent.
</p>

<p align="center">
  <a href="https://github.com/nassim-arifette/mobile-runner/releases/latest"><img src="https://img.shields.io/github/v/release/nassim-arifette/mobile-runner?label=release&amp;color=6355e8" alt="Latest release"></a>
  <a href="https://github.com/nassim-arifette/mobile-runner/actions/workflows/test.yml"><img src="https://github.com/nassim-arifette/mobile-runner/actions/workflows/test.yml/badge.svg?branch=main" alt="Tests on main"></a>
  <a href="docs/MCP-IMPROVEMENTS.md"><img src="https://img.shields.io/badge/MCP-52%20tools-6355e8" alt="52 MCP tools"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-6355e8" alt="MIT or Apache-2.0"></a>
</p>

<p align="center">
  <a href="https://mobile-runner-five.vercel.app/"><strong>Website</strong></a> ·
  <a href="#quick-start"><strong>Download</strong></a> ·
  <a href="#a-quick-tour">Screenshots</a> ·
  <a href="#device-groups">Device&nbsp;groups</a> ·
  <a href="#connect-your-ai-agent">MCP</a> ·
  <a href="docs/GUIDE.md">Guide</a>
</p>

<p align="center">
  <a name="twelve-devices-in-one-window"></a>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-group-dark.png">
    <img src="assets/screenshots/studio-group-light.png" width="100%" alt="Six iPhone 17 Pro simulators above six Android 15 emulators in Studio. The two test apps on the right both show Count 3.">
  </picture>
</p>

<p align="center">
  Six iPhones and six Android emulators running together on one Linux host.<br>
  <a href="assets/demo/mobile-runner-showcase.gif">Demo</a> ·
  <a href="https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/mobile-runner-showcase.mp4">MP4&nbsp;(38s)</a> ·
  <a href="assets/screenshots/README.md">All 20 screenshots</a> ·
  <a href="https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/mobile-runner-0.2.0-screenshots.zip">7 PNGs (ZIP)</a>
</p>

## What's new in v0.2.0

- **[Start a group of devices](#device-groups)** with a memory check before each launch. Retry only the devices that failed to start.
- **[Upload a build once](#install-one-build-on-selected-devices)**, choose the recipients and compare RAM before and after installation.
- **[Open x86Sim in Studio](#start-an-apple-simulator-in-studio)** alongside Android. The x86Sim 0.22.1 catalog lists 85 variants across five Apple device families.
- **[Connect an AI agent](#connect-your-ai-agent)** to 52 MCP tools, including 42 with structured results. Agents can check the session and visible controls before tapping.

[Release notes](https://github.com/nassim-arifette/mobile-runner/releases/tag/v0.2.0) · [Previous release](https://github.com/nassim-arifette/mobile-runner/releases/tag/v0.1.0) · [Memory benchmarks](#how-many-devices-fit-on-one-computer)

## A quick tour

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="assets/screenshots/studio-live-dark.png">
        <img src="assets/screenshots/studio-live-dark.png" width="100%" alt="NASA’s YouTube channel open on an Android 15 emulator and an x86Sim iPhone in Studio.">
      </a>
      <b>Side by side.</b> Tap, swipe or type on either phone.
    </td>
    <td width="50%" valign="top">
      <a href="assets/screenshots/studio-take-over-dark.png">
        <img src="assets/screenshots/studio-take-over-dark.png" width="100%" alt="Studio blocks an agent’s tap on the Pixel while the user has control.">
      </a>
      <b>Take over.</b> Pause agent input on one phone.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <a href="assets/screenshots/studio-test-dark.png">
        <img src="assets/screenshots/studio-test-dark.png" width="100%" alt="Four YouTube navigation steps pass on both phones in the Test panel.">
      </a>
      <b>Run a test.</b> Compare each step across both phones.
    </td>
    <td valign="top">
      <a href="assets/screenshots/studio-new-device-dark.png">
        <img src="assets/screenshots/studio-new-device-dark.png" width="100%" alt="New device shows the memory estimate and Start both button for Android + iPhone.">
      </a>
      <b>New device.</b> Check RAM before starting a pair.
    </td>
  </tr>
</table>

The first screenshot shows a live session. The other three use a demo session. [Browse the full gallery](assets/screenshots/README.md) or jump to [44 iPhones](#44-iphones-in-one-window), [36 devices](#36-devices-in-one-window) or [12 Android emulators](#install-one-build-on-selected-devices).

## Quick start

Download the ZIP for your computer and open a terminal in the extracted folder. Windows and Linux share one ZIP. If your devices are already set up, launch Studio directly.

| Download | Open Studio |
| --- | --- |
| [Windows x64](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/mobile-runner-0.2.0-x64.zip) | `.\windows-x64\mobile-runner.exe studio` |
| [Linux x64](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/mobile-runner-0.2.0-x64.zip) | `./linux-x64/mobile-runner studio` |
| [Mac · Apple silicon](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/mobile-runner-0.2.0-macos-arm64.zip) | `./mobile-runner studio` |
| [Mac · Intel](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/mobile-runner-0.2.0-macos-x64.zip) | `./mobile-runner studio` |

[Verify the download with SHA-256](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.2.0/SHA256SUMS.txt). Linux requires glibc 2.28 or later. The Mac builds have no Apple Developer ID signature or notarization. If macOS blocks launch, see [Apple’s guidance](https://support.apple.com/en-us/102445) or [build from source](#build-from-source).

For the commands below, add the executable’s folder to `PATH` or replace `mobile-runner` with its path above.

<details>
<summary>Upgrade from v0.1.0</summary>

Finish active tests, close Studio and stop the MCP server. Replace the executable, check `mobile-runner --version` and reconnect your agent.

</details>

### Start your first Android device

Install a JDK (17 or later) and enable [hardware acceleration](https://developer.android.com/studio/run/emulator-acceleration). Run setup once to review the Android SDK terms and create a virtual Pixel named `MobileRunner`.

```sh
mobile-runner setup android
mobile-runner studio
```

In the browser, choose **Start** beside the Pixel under **Ready to start**. Click its screen to tap, drag to swipe or use your keyboard to type. If the device is missing, open **Setup** in the sidebar.

**No app build yet?** Stop the Pixel and try the [example](examples/android-settings.json) in the ZIP. It starts the emulator, opens Android Settings, saves a PNG in `artifacts/` and stops the emulator.

```sh
mobile-runner run examples/android-settings.json
```

[Add an iPhone](#what-runs-where) · [Test your own app](#test-your-own-app) · [Explore Studio](docs/GUIDE.md#studio-at-a-glance)

## What runs where

| Host | Android | iPhone |
| --- | --- | --- |
| Windows | WHPX | [x86Sim](#start-an-apple-simulator-in-studio) in WSL 2 or [vphone](WINDOWS-IOS.md) |
| Linux | KVM | [x86Sim](#start-an-apple-simulator-in-studio) or [vphone](docs/GUIDE.md#use-an-existing-vphone-linux-engine) |
| macOS | Apple HVF | Xcode Simulator |

The Android Emulator uses the [host’s hypervisor](docs/GUIDE.md#one-computer-two-local-devices). On macOS, that’s Apple’s Hypervisor framework (HVF).

**On a Mac**, install Xcode, an iOS Simulator runtime, Node.js and Appium. Run `mobile-runner setup ios`, then choose **New device → Android + iPhone → Start both** to open a pair.

**On Windows and Linux**, iPhone support is experimental. Mobile Runner ships no Apple software. Review the [Xcode](https://www.apple.com/legal/sla/docs/xcode.pdf) and [Developer Program](https://developer.apple.com/support/downloads/terms/apple-developer-program/Apple-Developer-Program-License-Agreement-English.pdf#page=16) terms before preparing an image. To exercise supported UIKit code from source without an Apple image, try [isim](docs/GUIDE.md#test-from-source-without-an-apple-image).

[Android phones, foldables, tablets, Wear OS and TV](docs/GUIDE.md#android-emulators-and-controls) · [Physical phones (protocol tests only)](docs/GUIDE.md#optional-attached-phones) · [Compare Windows engines](WINDOWS-IOS.md)

### Start an Apple simulator in Studio

Already have an x86Sim device? Under **Ready to start**, click **Start** on the row labeled **Apple simulator · x86Sim**. Its screen opens in the same grid as Android. **iPhone VM · vphone** starts a different engine.

![Start button for a saved iPhone 17 Pro using x86Sim in WSL 2](assets/screenshots/studio-x86sim-start.png)

For a first install, use Linux x64 or WSL 2 with glibc 2.39 or later. If you use a custom launcher, [check its configuration](docs/GUIDE.md#using-x86sim) before running setup.

```sh
mobile-runner setup x86sim
mobile-runner check-x86sim
mobile-runner studio
```

Read the memory and graphics checks before downloading a runtime. On Windows, check the RAM available inside WSL 2. A profile can appear in the catalog even if WSL has too little RAM to boot it.

You don’t need a dedicated graphics card. On Windows, phones draw on the CPU until you run `mobile-runner setup x86sim --gpu` once. After that they can use the GPU built into your processor, if it supports Direct3D 12 Shader Model 6.6. [Set up the GPU](docs/GUIDE.md#draw-on-the-gpu)

1. Open **Apple simulators → Devices**. Choose an iPhone, iPad, Apple Watch, Apple TV or Apple Vision Pro.
2. Under **Get runtimes**, download a compatible OS. Allow extra disk space for extraction. Choose **Back to devices**, name the profile and click **Create device**.
3. Under **Saved devices**, choose **Start in Studio**. For a new pair, use **New device → Android + iPhone → Apple simulator · x86Sim**.

Use [**Controls**](docs/GUIDE.md#inspect-control-and-pair-devices) for logs, network capture, accessibility, performance and Watch pairing. **All tools** lists the installed engine’s tools. Choose **Open hub** for interactive Web Inspector, audio, streaming or 3D views in a separate tab.

## Device groups

Choose **Device groups** next to **New device** on the start screen. If a device is already running, open **Run test → Device groups**. You can also press <kbd>Ctrl</kbd>+<kbd>K</kbd> (<kbd>⌘</kbd>+<kbd>K</kbd> on Mac) and search for **Device groups**.

Start with two devices. Pick an Android template and a copy count, or use **List devices** to select powered-off x86Sim profiles. You can mix Android and Apple devices in one group.

1. **Check capacity** estimates how many devices fit while leaving RAM free for the host.
2. **Start live group** boots one device at a time and keeps the screens open. Retry failed starts while the others keep running. Idle devices pause to save CPU and wake on their next action. Choose **When idle → Stay awake** if their apps must keep working in the background.
3. Under **Run test → Live sessions**, select the group and click **Measure selected devices** before and after launching your app. Select a device and press <kbd>P</kbd> to inspect its CPU and memory use.

For unattended tests, [queue up to 64 jobs](docs/GUIDE.md#start-a-device-group) and set **Parallel tests** to run up to eight at once. Each worker stops when its test finishes.

### 36 devices in one window

We ran [31 iPhones and five Android emulators](assets/screenshots/README.md#a-mixed-group-of-36) together. In the last row, you can see the counter app running on both platforms.

[![All 36 screens visible at once in Studio. The bottom row contains both platforms.](assets/screenshots/studio-group-36.png)](assets/screenshots/studio-group-36.png)

### Install one build on selected devices

We sent one APK to Pixel 07 through Pixel 12. The six recipients in the bottom row kept independent counts. We checked all six devices in the top row to confirm the app was absent.

[![Twelve Android emulators in Studio. The six selected devices show independent counts from 1 to 6.](assets/screenshots/studio-group-android.png)](assets/screenshots/studio-group-android.png)

1. Open a device’s **More actions → Install on selected devices…**. Choose an APK for Android or a compatible IPA for x86Sim or vphone.
2. Check the recipients by name or use **Select by count in list order**. Enable **Compare RAM before and after install** if you want both readings. Review the names and install.
3. Under **Live sessions**, use **Check an app on selected devices** with the Android package or x86Sim bundle ID. Include one device outside the original selection to verify where the app went.

**Adding a seventh Android phone?** Select all seven, choose the same APK and enter its package ID in **Skip identical APKs for this package**. If the first six match, they keep running and only the seventh installs the app.

### Which resources do devices share?

Each device has its own writable app data. Temporary Android copies discard changes when stopped. x86Sim profiles keep their apps and data.

- **Android** can share unchanged pages of a [file-backed Quick Boot snapshot](docs/GUIDE.md#share-android-startup-memory). A write gives that device a private page. For screenshots, use a standard Android image. An automated test device (ATD) can return a black preview.
- **x86Sim** can reuse translated code. **Check shared code** finds compatible files before boot. **Measure selected devices** checks for shared pages in RAM on supported hosts. The optional [density preset](setup/x86sim/README.md#a-density-preset-for-small-foreground-apps) reduces background services and can affect apps that depend on them.

### How many devices fit on one computer?

These are separate runs of a small counter app. Each group ran on one Linux host with eight virtual CPUs, 32,096 MiB of RAM, KVM and an NVIDIA Tesla T4. Larger apps can use more memory.

| Live group | What we verified | Host PSS |
| --- | --- | ---: |
| [31 iPhones + 5 Android devices](assets/screenshots/studio-group-36.png) | 20 taps across eight counters | 20.04 GiB |
| [44 iPhones](assets/screenshots/studio-group-44.png) on x86Sim 0.22.1 | 485 inputs with the app preinstalled | 19.17 GiB |
| 12 standard Android 15 emulators | 1,224 inputs including a check after 90 seconds idle | 17.41 GiB |
| 34 Android 15 ATDs (640 MiB per guest) | 3,468 inputs with shared snapshot pages | 19.04 GiB |
| 43 Android 11 ATDs (512 MiB per guest) | Two of three runs passed 4,386 inputs each | 20.91–20.93 GiB |

Proportional set size (PSS) divides shared memory among processes. The totals count the x86Sim graphics helper once and exclude browser and GPU memory. On x86Sim 0.22.1, reinstalling the app on all 44 phones took the host below its memory reserve.

On 12 iPhones with x86Sim 0.22.0, the density preset cut active RAM by **20.6%**. On three standard Android 15 emulators, lowering guest RAM from 2 GiB to 1 GiB each cut active host RAM by **40.4%** and added **6.8 seconds** to the median cold start.

[Full results and limits](PERFORMANCE.md#live-device-group-results) · [Installation isolation test](PERFORMANCE.md#can-one-installation-affect-a-different-device) · [Measurements on a 16 GB Windows PC](PERFORMANCE.md#windows-memory-usage-with-multiple-devices)

### 44 iPhones in one window

In this [separate run](assets/screenshots/README.md#a-group-of-44-iphones), ten iPhones ran the counter and 34 stayed on the Home Screen. The Performance panel shows the selected phone’s memory and the GPU helper shared by all 44.

[![Studio shows 44 iPhone screens with the Performance panel open on the right.](assets/screenshots/studio-group-44.png)](assets/screenshots/studio-group-44.png)

## Test your own app

Suppose someone taps **Get started** on Android and iPhone. Do both builds show **Create account**?

Open **Run test** (<kbd>T</kbd>) and select both phones under **Live sessions**. In **Apps**, enter the Android package name (`applicationId`) and Apple bundle ID (`CFBundleIdentifier`). Choose **Installed app** or select **Local build** and add its path.

| Engine | Local build |
| --- | --- |
| Android | `.apk` |
| Xcode | Simulator `.app` |
| x86Sim | [Compatible bundle or archive](docs/GUIDE.md#using-x86sim) |
| vphone | Device `.ipa` |

Under **Steps**, replace these labels with the ones in your app.

| Wait for | Tap | Expect |
| --- | --- | --- |
| `Welcome` | `Get started` | `Create account` |

Set **Screenshots and step timings** to **Every run** and start the test. If a step fails, the other devices continue. Inspect the screenshot, fix the build and rerun just the failed device.

### Run one test on every device

Choose **Copy scenario** and save the JSON as `test.json`. Set `MOBILE_STUDIO_URL` in your terminal to the private value from **Connect an AI agent**. Keep Studio open and run the test on the same sessions.

```sh
mobile-runner run --join test.json
```

For CI, use a scenario that starts and stops its own devices. The [Android example](examples/android-counter.json) taps one of two counters and checks that the other stays at zero. The [Android and iPhone example](examples/pair-counter.json) checks that both reach one. [Build and run the paired sample](docs/GUIDE.md#run-the-same-test-on-android-and-iphone).

## Connect your AI agent

Choose **Connect an AI agent** in Studio. Pick Claude Code, Codex, Cursor or another Model Context Protocol (MCP) client. Click **Copy configuration**, follow the instructions for that client and restart it while Studio stays open.

> [!IMPORTANT]
> The copied configuration contains a private link. Anyone with access to it can control every device in this Studio and install local files. Keep it out of source control and chat. Copy a fresh configuration after restarting Studio.

### Ask your agent

With both builds already on the welcome screen, try this prompt.

```text
Use the Android phone and iPhone already open in Mobile Runner.
Read both screens. On each phone, tap “Get started” once and check
that “Create account” appears. Stop before creating an account.
Save a screenshot for each phone, even on failure. Report the result
and screenshot path for each device. If a tap fails, don’t repeat it.
```

Follow calls in [**Activity**](docs/GUIDE.md#run-several-phones-on-one-pc). Choose **Take over** to block agent actions on one phone while you inspect it. The agent can still read that screen and work on the other phone. Click **Hand back** when you’re done. The hold also expires after 30 minutes of inactivity.

[![Demo session in Studio. The Activity panel shows Claude Code reading the iPhone screen and tapping Live on the Pixel.](assets/screenshots/studio-agent-dark.png)](assets/screenshots/studio-agent-dark.png)

<details>
<summary>Run an MCP server without Studio</summary>

With `mobile-runner` on your `PATH`, use this configuration for Claude Code (`.mcp.json`) or Cursor (`.cursor/mcp.json`).

```json
{
  "mcpServers": {
    "mobile-runner": { "command": "mobile-runner", "args": ["mcp"] }
  }
}
```

For Codex, add this entry to `~/.codex/config.toml`.

```toml
[mcp_servers.mobile-runner]
command = "mobile-runner"
args = ["mcp"]
```

This server manages separate sessions. Ask the agent to call `devices`, start a configured pair with `start_pair`, then call `sessions` with `{"capabilities":true}`. Use the returned target and session number together so a later command cannot act on a replacement device.

</details>

[Tool catalog and examples](docs/MCP-IMPROVEMENTS.md#using-the-managed-server) · [Check a screen before tapping](docs/MCP-IMPROVEMENTS.md#check-the-selected-page-before-tapping) · [Share devices across agents](docs/GUIDE.md#run-several-phones-on-one-pc)

## Commands

| Command | Use it to |
| --- | --- |
| `mobile-runner doctor` | Find configured engines and devices |
| `mobile-runner list-x86sim` | List Apple models, runtimes and saved profiles |
| `mobile-runner android adb devices -l` | Check attached Android devices |
| `mobile-runner tools` | Inspect the managed MCP tools and their arguments |
| `mobile-runner mcp --studio` | Start an MCP server with a Studio view of its sessions |
| `mobile-runner run scenario.json out` | Run a standalone scenario and save screenshots in `out` |

[All commands](docs/GUIDE.md#commands) · [Build an iOS app from source](docs/GUIDE.md#compile-a-trusted-ios-project) · [Native x86Sim tools](docs/GUIDE.md#managed-and-native-automation)

## Privacy and security

Studio listens on `127.0.0.1` and creates a new token at startup. On a shared computer, use `mobile-runner studio --no-browser` and open the printed link yourself. Outside an interactive terminal, Studio prints the location of a [private link file](docs/GUIDE.md#one-computer-two-local-devices).

Studio’s **Take over** applies to connected agents and joined scenarios. The native x86Sim hub and tools act independently. Keep the hub link private and use test accounts. Cloned profiles, screenshots, device logs and reports can contain personal data.

## Build from source

Use a recent stable Rust toolchain. We tested with Rust 1.100.

```sh
git clone https://github.com/nassim-arifette/mobile-runner
cd mobile-runner
cargo build --release --locked
./target/release/mobile-runner studio
```

On Windows, run `.\target\release\mobile-runner.exe studio`. Before submitting a change, run `python -B tests/preflight.py`. These checks run without a device.

[Architecture and prerequisites](docs/ARCHITECTURE.md) · [Local HTTP server patches](third_party/tiny_http/PATCHED.md) · [CI workflow](.github/workflows/test.yml)

## License

Mobile Runner is available under the [MIT license](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.

Unless you state otherwise, any contribution you submit for inclusion in Mobile Runner, as defined in the Apache License 2.0, is dual licensed as above, without any additional terms or conditions.

Studio uses [Geist and Geist Mono](studio/fonts/OFL.txt) under the SIL Open Font License 1.1.
