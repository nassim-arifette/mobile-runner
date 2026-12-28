<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/banner-light.png">
    <img src="assets/brand/banner-light.png" alt="Mobile Runner: Run Android and iPhone side by side. Test with your AI agent." width="100%">
  </picture>
</p>

<p align="center">
  <b>Run Android and iPhone side by side on your own computer.<br>Drive them yourself, or let your AI agent test your app on both.</b>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#test-your-own-app">Test your own app</a> ·
  <a href="#connect-your-ai-agent">Connect your AI agent</a> ·
  <a href="#run-one-test-on-every-device">Automate tests</a> ·
  <a href="#twelve-devices-in-one-window">Device farm</a> ·
  <a href="#what-runs-where">What runs where</a> ·
  <a href="docs/GUIDE.md">Full guide</a>
</p>

<p align="center">
  <a href="https://github.com/nassim-arifette/mobile-runner/releases/latest"><img src="https://img.shields.io/github/v/release/nassim-arifette/mobile-runner?label=download" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Windows%20x64%20%C2%B7%20Linux%20x64%20%C2%B7%20macOS-7c6cf6" alt="Windows x64, Linux x64 and macOS">
  <a href="docs/MCP-IMPROVEMENTS.md"><img src="https://img.shields.io/badge/MCP-52%20tools-7c6cf6" alt="52 MCP tools"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-7c6cf6" alt="License: MIT or Apache-2.0"></a>
</p>

<p align="center">
  <a href="assets/demo/mobile-runner-showcase.mp4">
    <img src="assets/demo/mobile-runner-showcase.gif" alt="Mobile Runner Studio in dark mode. Android and iPhone open YouTube, browse NASA’s channel and show live iPhone performance readings." width="100%">
  </a>
  <br>
  <a href="assets/demo/mobile-runner-showcase.mp4">Watch the 38-second demo (MP4)</a>
</p>

---

## Why Mobile Runner

Testing a mobile app usually means two machines, two toolchains and a lot of switching back and forth. Mobile Runner puts the phones on one screen and one engine behind them.

- **Both platforms, one window.** Android emulators and iPhones (the Xcode Simulator on a Mac, [experimental engines](#what-runs-where) on Windows and Linux) run next to each other in **Studio**, a local web app. Tap, type and swipe, or drop an APK on Android or a compatible IPA on x86Sim or an iPhone VM. Use **Install on selected devices…** in a card menu to send one file to a group.
- **Android emulators.** Choose SDK profiles for phones, tablets, foldables, Wear OS, TV, Automotive, XR, glasses and desktop. [Browse system images and controls](docs/GUIDE.md#android-emulators-and-controls), adjust graphics and memory, simulate conditions and record the preview.
- **Built for AI agents.** Claude Code, Codex, Cursor and other [MCP](https://modelcontextprotocol.io) clients can [start devices, find controls and verify actions](docs/MCP-IMPROVEMENTS.md) through one server. Connect it through Studio to watch each call live.
- **You stay in control.** See which agent is working on which device, follow its activity feed and **Take over** a phone with one click. While you hold a device, the agent can still look at it, but its actions there are refused until you **Hand back**. A hold lasts 30 minutes and renews while you keep using the device.
- **[Device farm](docs/GUIDE.md#start-a-device-farm).** Start a live group, send one build to selected devices, or queue up to 64 jobs with up to eight tests in parallel. Check host memory before launching.
- **Local and private.** Everything runs on your computer. Studio listens on `127.0.0.1` only, and every action needs a secret created for that session.

## A quick tour

<table>
  <tr>
    <td width="50%">
      <a href="assets/screenshots/studio-live-dark.png">
        <img src="assets/screenshots/studio-live-dark.png" alt="Studio in dark mode showing NASA’s YouTube channel on an Android 15 emulator and an x86Sim iPhone side by side" width="100%">
      </a>
    </td>
    <td width="50%">
      <a href="assets/screenshots/studio-take-over-dark.png">
        <img src="assets/screenshots/studio-take-over-dark.png" alt="Studio blocks an agent’s tap on the Pixel while the user has control. The agent can still read the iPhone screen." width="100%">
      </a>
    </td>
  </tr>
  <tr>
    <td><b>Side by side.</b> Compare Android and iPhone at a glance. Click a screen to tap it, or type with your keyboard.</td>
    <td><b>Take over.</b> Use a device yourself while an agent works. Its actions there are refused until you click <b>Hand back</b>.</td>
  </tr>
  <tr>
    <td>
      <a href="assets/screenshots/studio-test-dark.png">
        <img src="assets/screenshots/studio-test-dark.png" alt="Studio’s Test panel shows the same four YouTube navigation steps passing on both devices" width="100%">
      </a>
    </td>
    <td>
      <a href="assets/screenshots/studio-new-device-dark.png">
        <img src="assets/screenshots/studio-new-device-dark.png" alt="The dark New device dialog with Android + iPhone selected, a memory meter and the Start both button" width="100%">
      </a>
    </td>
  </tr>
  <tr>
    <td><b>Test on every device.</b> See each step pass or fail on each device as it runs, then rerun only what failed.</td>
    <td><b>New device.</b> Start an Android phone, an iPhone or both at once, or connect one that is already running.</td>
  </tr>
</table>

Select a device and press <kbd>P</kbd> or choose **More → Performance** to see its CPU and host memory usage over time. Studio shows the GPU helper separately when x86Sim reports it. [How to read the measurements](PERFORMANCE.md#per-device-performance-in-studio).

Studio also has a command palette (<kbd>Ctrl</kbd>+<kbd>K</kbd>, or <kbd>Cmd</kbd>+<kbd>K</kbd> on a Mac), single-key shortcuts (press <kbd>?</kbd>), light and dark themes, device renaming (<kbd>F2</kbd>), an element inspector, a memory meter when you add a device, and automatic sleep for idle devices (**Keep awake** keeps one running).

The demo combines three live recordings of Devin using [Runner Browser](docs/GUIDE.md#browse-the-web-on-a-test-emulator) on Android 15 and Safari on an x86Sim iPhone. Both ran on one Linux host with an NVIDIA T4. See [how we recorded the demo and measured preview latency](PERFORMANCE.md#live-studio-recordings) and [which screenshots use staged sessions](assets/screenshots/README.md).

### Twelve devices in one window

Six iPhone simulators and six Android emulators ran together on one Linux host. The last column shows our test app after three verified taps on each platform.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-farm-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/studio-farm-light.png">
  <img src="assets/screenshots/studio-farm-dark.png" alt="Studio grid with six iOS 27.2 devices above six Android 15 devices. Both counters on the right show Count 3." width="100%">
</picture>

[Start a device farm](docs/GUIDE.md#start-a-device-farm) · [Dark PNG](assets/screenshots/studio-farm-dark.png) · [Light PNG](assets/screenshots/studio-farm-light.png) · [Memory and timing results](PERFORMANCE.md#live-device-farm-results)

<details>
<summary>More screenshots of 36 devices together, 44 iPhones and 12 Android emulators</summary>

**[31 iPhones and 5 Android devices](assets/screenshots/studio-farm-36.png)**

We checked 20 taps across eight counters. After the capture, the devices and shared graphics helper used 20.04 GiB of host RAM. We captured each group separately on a Linux host with 32,096 MiB of RAM and a Tesla T4.

<img src="assets/screenshots/studio-farm-36.png" alt="Mobile Runner Studio showing 31 iOS simulators and five Android emulators at the same time." width="100%">

**[44 iPhones sharing a GPU helper](assets/screenshots/studio-farm-44.png)**

<img src="assets/screenshots/studio-farm-44.png" alt="A single grid of 44 iPhones. The Performance panel reports the selected phone’s memory and the cost of the shared graphics helper." width="100%">

**[One APK installed on six of twelve Android devices](assets/screenshots/studio-farm-android.png)**

<img src="assets/screenshots/studio-farm-android.png" alt="Six Android home screens above six instances of the same app with independent counters from 1 to 6." width="100%">

[How we captured these groups](assets/screenshots/README.md#live-device-farm)
</details>

## Quick start

**1. Get Mobile Runner.** Download the ZIP for your computer, unpack it and put the executable on your `PATH`.

| Computer | [v0.1.0 downloads](https://github.com/nassim-arifette/mobile-runner/releases/tag/v0.1.0) | Executable inside the folder |
| --- | --- | --- |
| macOS · Apple silicon | [Mac arm64](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.1.0/mobile-runner-0.1.0-macos-arm64.zip) | `mobile-runner` |
| macOS · Intel | [Mac x64](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.1.0/mobile-runner-0.1.0-macos-x64.zip) | `mobile-runner` |
| Windows x64 | [Windows and Linux x64](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.1.0/mobile-runner-0.1.0-x64.zip) | `windows-x64\mobile-runner.exe` |
| Linux x64 | [Windows and Linux x64](https://github.com/nassim-arifette/mobile-runner/releases/download/v0.1.0/mobile-runner-0.1.0-x64.zip) | `linux-x64/mobile-runner` |

On a Mac, check **Apple menu → About This Mac** to identify your chip. You can also run `./mobile-runner studio` from the extracted folder. The Mac builds have no Apple Developer ID signature or notarization, so macOS may block the first launch. See [Apple’s guidance](https://support.apple.com/en-us/102445) or [build from source](#build-from-source).

**2. Set up Android once.** Install a JDK 17 or later and check that [hardware acceleration](https://developer.android.com/studio/run/emulator-acceleration) works on your computer. Then run this command. It installs the Android SDK (you review the SDK terms in the terminal) and creates a phone called `MobileRunner` with the newest Pixel profile your Android tools know (the Pixel 10 with current tools).

```sh
mobile-runner setup android
```

**3. Open Studio.**

```sh
mobile-runner studio
```

Studio opens in your browser and prints its private link in the terminal. (Started without a terminal, it saves the link in a private file instead; see [Privacy and security](#privacy-and-security).)

Click **New device**, open the **Android** tab and start your phone. Click **Setup** at the bottom of the sidebar to see what is ready and what is missing on this computer.

> [!TIP]
> Want an iPhone next to it? Read [What runs where](#what-runs-where) first: iPhone support outside macOS depends on third-party engines. Then run `mobile-runner setup ios` and follow what it prints. On a Mac, install Xcode, an iOS Simulator runtime, Node.js and Appium first. On Windows, install vphone-windows first. x86Sim and isim have their own `setup x86sim` and `setup isim`.

## Test your own app

Can a new user reach your sign-up screen on both platforms? Try this check with an agent or run it yourself in Studio.

### Ask your agent

[Connect your agent to Studio](#connect-your-ai-agent), then copy this prompt. Replace the build paths, app IDs and screen labels with yours.

```text
Use Mobile Runner to test my app on the Android phone and iPhone
already open in Studio. Resolve these paths from the project root.

On Android, install build/app-debug.apk and launch com.example.myapp.debug.
On iPhone, install build/MyApp.app and launch com.example.myapp.

On each phone, wait for "Welcome", tap "Get started" once
and verify that "Create account" appears.
Stop there without creating an account.

Save a screenshot on each phone, even if a step fails. Return a table
with one row per phone, the result (pass or fail) and the screenshot
path. For failures, include the first failed step, what you expected
and what you saw instead.
```

### Run it yourself in Studio

Click **Run test** (or press <kbd>T</kbd>) and select your devices. Under **Apps**, choose **Local build** and enter the app ID and full build path for each platform. For an **Installed app**, enter just its ID.

| Platform | App ID | Local build |
| --- | --- | --- |
| Android | **Package name** from your build’s `applicationId` | `app-debug.apk` |
| iPhone | **Bundle ID** from your app’s `CFBundleIdentifier` | A Simulator `.app` for Xcode, a device `.ipa` for vPhone, or a [compatible x86Sim build](docs/GUIDE.md#using-x86sim) |

Under **Steps**, use the exact labels from your app.

| Wait for | Tap | Expect |
| --- | --- | --- |
| `Welcome` | `Get started` | `Create account` |

Choose **Every run** under **Screenshots and step timings** to capture both results. Click **Run on 2 devices**. If one phone fails, open its screenshot to see where it stopped. After a fix, click **Rerun failed device** to retry just that phone.

[Build an iOS app from source](docs/GUIDE.md#compile-a-trusted-ios-project) · [Save screenshots and step timings](docs/GUIDE.md#test-your-own-builds-in-studio)

## Connect your AI agent

**Share the devices you see in Studio.** Click **Connect an AI agent** at the bottom of the sidebar, choose your client and click **Copy configuration**. Add it where Studio tells you (for Claude Code, `.mcp.json` in your project folder), then restart the agent with Studio still open. Your agent then works on the same devices you are looking at, and Studio shows each call it makes.

<p align="center">
  <img src="assets/screenshots/studio-agent-dark.png" alt="Studio’s Activity panel shows Claude Code reading the iPhone screen and tapping Live on the Pixel, with both YouTube screens visible" width="100%">
</p>

> [!IMPORTANT]
> That configuration contains a private link to this Studio. Anyone who has it can control all your devices and install files from your computer on them. Studio hides its token until you click **Reveal token**. The link works only while this Studio is open: after a restart, copy the configuration again. Never paste it anywhere public.

**Or run a headless MCP server.** Add this to your client's MCP configuration (`.mcp.json` in your project folder for Claude Code, `.cursor/mcp.json` for Cursor), with `mobile-runner` on your `PATH`. Devices it starts are separate from Studio's and stop when the agent exits.

```json
{
  "mcpServers": {
    "mobile-runner": { "command": "mobile-runner", "args": ["mcp"] }
  }
}
```

For Codex, add the same server to `~/.codex/config.toml`:

```toml
[mcp_servers.mobile-runner]
command = "mobile-runner"
args = ["mcp"]
```

Try the [example prompt](#ask-your-agent). In headless mode, ask the agent to start the devices with `start_pair` first.

Calls to different devices run in parallel, and calls to the same device keep their order. Start with `sessions` and `{"capabilities":true}` to see which tools each device supports. Use `scroll_until` to find a control, then `tap_and_observe` with `expect` to verify the result. See the [MCP examples](docs/MCP-IMPROVEMENTS.md#using-the-managed-server) or run `mobile-runner tools` for the full catalog.

## Run one test on every device

Once you’ve [tested your app in Studio](#test-your-own-app), you can save the same steps and run them from a terminal or in CI.

**Copy scenario**, at the bottom of the Test panel, copies the test as JSON. Save it as `test.json` and set `MOBILE_STUDIO_URL` to Studio's private link: the configuration from **Connect an AI agent** contains it ([details in the guide](docs/GUIDE.md#test-your-own-builds-in-studio)). Then run it again on the same devices while Studio is open:

```sh
mobile-runner run --join test.json
```

To run a test without Studio, for example in CI, add the steps that start and stop devices. A scenario is a list of the same tool calls an agent makes. [This one](examples/pair-counter.json) starts an Android phone and an iPhone, installs the app on each, waits for **Count 0**, taps it, requires **Count 1** on both and saves a screenshot of each:

```json
[
  {"name":"start_pair","arguments":{"avd":"MobileRunner"}},
  {"name":"run_matrix","arguments":{
    "targets":["android","ios"],
    "steps":[
      {"name":"wait_ready","arguments":{"timeout_ms":300000}},
      {"name":"install","only":["android"],"arguments":{"path":"artifacts/counter.apk"}},
      {"name":"install","only":["ios"],"arguments":{"path":"artifacts/counter.app"}},
      {"name":"launch","arguments":{"id":"org.example.mobilercounter"}},
      {"name":"wait_for","arguments":{"label":"Count 0","timeout_ms":30000}},
      {"name":"tap_element","arguments":{"label":"Count 0"}},
      {"name":"wait_for","arguments":{"label":"Count 1","timeout_ms":30000}}
    ],
    "snapshot":{"limit":40}
  }},
  {"name":"screenshot","arguments":{"target":"android"}},
  {"name":"screenshot","arguments":{"target":"ios"}},
  {"name":"stop","arguments":{"target":"android"}},
  {"name":"stop","arguments":{"target":"ios"}}
]
```

As written, it runs on a Mac with one iPhone Simulator. With several, add `"ios":{"udid":"<UDID>"}` to the `start_pair` arguments, with a UDID from `mobile-runner doctor`. From a clone of this repository, build the two counter apps first, then run it. The Android build needs `ANDROID_HOME` set to an Android SDK with a platform and Build Tools installed: set `COMPILE_SDK` and `BUILD_TOOLS` to their versions:

```sh
COMPILE_SDK=35 BUILD_TOOLS=35.0.1 bash tests/counter/build.sh
bash tests/counter-ios/build.sh
mobile-runner run examples/pair-counter.json artifacts/pair
```

On Windows or Linux, point the iPhone steps to your engine and build ([see the guide](docs/GUIDE.md#run-the-same-test-on-android-and-iphone)).

Each device runs its steps in order and stops at its first failure; the others carry on. The two `screenshot` steps save their PNGs in `artifacts/pair`. Add `"evidence":{"when":"always"}` to the `run_matrix` arguments to keep a screenshot of every device and a report of the run in the `reports` folder of the Mobile Runner home folder.

## What runs where

| Your computer | Android | iPhone | How it is tested |
| --- | --- | --- | --- |
| **Windows x64** | Android Emulator (WHPX) | [vphone-windows](https://github.com/atomsprout/vphone-windows), or [x86Sim](https://github.com/x86sim/x86sim) in WSL2 | Manual runs on a 16 GB PC: Android 15 with an iPhone on vphone-windows, and Android 15 with isim. CI builds and runs simulated-device tests. iPhone engines are experimental |
| **Linux x64** | Android Emulator (KVM) | [vphone-linux](https://github.com/YahiaAngelo/vphone-linux) or [x86Sim](https://github.com/x86sim/x86sim) | In CI: two Android 15 emulators, then Android 17 with isim (not real iOS). iPhone engines are experimental |
| **macOS** | Android Emulator | Xcode Simulator through [Appium XCUITest](https://github.com/appium/appium-xcuitest-driver) | In CI: the iPhone Simulator on Apple Silicon and Intel Macs, and Android 10 with the iPhone Simulator together on an Intel Mac |

On Windows or Linux, open **Apple simulators** in Studio after setting up [x86Sim](docs/GUIDE.md#using-x86sim). Choose an iPhone, iPad, Apple Watch, Apple TV or Apple Vision Pro, install a compatible runtime and choose **Create device**. Choose [**Start in Studio**](docs/GUIDE.md#create-and-run-an-apple-simulator) to open the screen on the same grid as Android. **Controls** shows live usage, hardware buttons, inspection tools and Watch pairing. **All tools** reads the installed engine's MCP catalog. **Open hub** brings up the local x86Sim interface in another tab for audio, streaming, 3D views and other interactive tools.

To test supported UIKit code without any Apple image on Windows or Linux, Mobile Runner supports [isim](docs/GUIDE.md#test-from-source-without-an-apple-image). You can also attach a USB Android phone over ADB or an iPhone through an existing Appium server. Those two connections are only tested against simulated protocols so far ([attached phones](docs/GUIDE.md#optional-attached-phones)).

> [!NOTE]
> **About iPhone on Windows and Linux.** Mobile Runner ships no Apple software. The iPhone engines above are independent projects with their own requirements (vphone-windows, for example, needs a compatible Vulkan GPU, 16 GB of RAM, WSL2 and about 150 GiB of free disk to create an image) and they are experimental: on vphone, app launches under ARM emulation can be slow. Apple's [Xcode](https://www.apple.com/legal/sla/docs/xcode.pdf) and [Developer Program](https://developer.apple.com/support/downloads/terms/apple-developer-program/Apple-Developer-Program-License-Agreement-English.pdf#page=16) agreements restrict the use of Apple software on non-Apple hardware. Check the terms that apply to you before preparing any image. Compare the engines in [WINDOWS-IOS.md](WINDOWS-IOS.md).

**How many devices?** Start with two. On a 16 GB Windows PC, with reduced guest RAM and display size, we have run one iPhone with one Android 15 emulator, or three Android 15 emulators, through the same test. See the [memory measurements](PERFORMANCE.md#windows-memory-usage-with-multiple-devices).

## Commands

| Command | What it does |
| --- | --- |
| `mobile-runner studio` | Open Studio in your browser. `--no-browser` starts it without opening a browser |
| `mobile-runner mcp` | Start the MCP server for an AI agent. `--join` connects it to the open Studio (the configuration from **Connect an AI agent** does this). `--studio` also starts a Studio for the same devices, without a browser: its private link is printed in a terminal, otherwise saved in `studio-url-<port>.txt` in the Mobile Runner home folder |
| `mobile-runner run [--join] SCENARIO.json [DIR]` | Run a test scenario. Prints one JSON line per step and saves screenshots in DIR (default `artifacts`). `--join` runs it on the devices of the open Studio |
| `mobile-runner setup android` / `setup ios` | Install and check what each platform needs. `setup isim` and `setup x86sim` set up the Linux engines |
| `mobile-runner list-x86sim` | List Apple models, resolutions, installed runtimes and saved devices |
| `mobile-runner android adb devices -l` | Run an installed Android SDK tool in the terminal. Use `adb`, `emulator`, `avdmanager` or `sdkmanager` followed by its native arguments |
| `mobile-runner x86sim help` | Show every command of the configured x86Sim installation. Replace `help` with any native command and its arguments |
| `mobile-runner x86sim mcp` | Run x86Sim's native agent server directly, independently of Studio sessions |
| `mobile-runner doctor` | Show the devices and engines found on this computer, as JSON |
| `mobile-runner tools` | List Mobile Runner's managed MCP tools and their arguments |

Run `mobile-runner --help` for the rest. The [guide](docs/GUIDE.md#commands) explains each command.

## Privacy and security

- **Local only.** Studio listens only on `127.0.0.1`, on a port the system picks. It answers only requests addressed to exactly that address and port, and every action needs a token created when Studio starts. The Studio page loads nothing from the internet.
- **Native x86Sim access.** The hub has its own control link. Keep it private. Native tools and the hub operate directly on x86Sim, outside Studio's agent holds. Some can change files, expose a device through a share link or publish builds. Review the arguments before running them.
- **The private link.** Studio prints its link (address and token) only when it runs in an interactive terminal. Started without one, for example by an MCP client with `mcp --studio`, in CI or with its output sent to a log, it prints only its address and the path of `studio-url-<port>.txt` in the Mobile Runner home folder. That file holds the link. Studio creates it for your user account only (mode 0600 on Linux and macOS, an access list for your account alone on Windows), checks this before it writes the link, and deletes the file when it exits. In a folder that cannot keep the file private, such as one on a FAT or exFAT drive or some network shares, it saves no file and says why: run Studio in a terminal, or set `MOBILE_RUNNER_HOME` to a private folder on a local disk. If Studio is killed, the file's link no longer opens anything, and the next Studio started without a terminal usually removes it.
- **The Mobile Runner home folder** is `MOBILE_RUNNER_HOME` if you set it, otherwise `%LOCALAPPDATA%\mobile-runner` on Windows or `~/.local/share/mobile-runner` on Linux and macOS.
- **Who can see the token.** Inside Studio, only the agent configuration shows the token, hidden until you click **Reveal token**. The link in your browser's address bar, the terminal that started Studio and the `studio-url-<port>.txt` file also hold it: keep them to yourself. To open your browser, `mobile-runner studio` hands it the link on a command line, which other accounts on a shared computer may be able to see. On such a computer, use `--no-browser` and open the printed link yourself.
- **A new start means a new token.** After a restart, old tabs show **Link expired** and agent configurations copied before stop working. Open the new link and copy the configuration again.
- **Your data.** Reports, screenshots and device logs can contain what is on the screen. Use test accounts and treat reports as private. Studio's activity feed shows typing as a character count, never the text, and is kept in memory only. Studio saves your display names, theme and layout in `studio-prefs.json` in the home folder, never the token.

## Build from source

You need a recent stable Rust (tested with Rust 1.100).

```sh
git clone https://github.com/nassim-arifette/mobile-runner
cd mobile-runner
cargo build --release --locked
./target/release/mobile-runner studio
```

On Windows, the executable is `.\target\release\mobile-runner.exe`. The Windows GNU target also needs a MinGW linker. Build it with `cargo build --release --locked --target x86_64-pc-windows-gnu`; the executable is then in `.\target\x86_64-pc-windows-gnu\release`.

Studio's HTTP server is tiny_http 0.12.0 with local fixes, kept in `third_party/tiny_http` ([what changed](third_party/tiny_http/PATCHED.md)).

Run `python -B tests/preflight.py` to check a change without a phone. The [architecture guide](docs/ARCHITECTURE.md) covers the prerequisites, module boundaries, adding a tool and bundling Studio.

## Learn more

- **[Full guide](docs/GUIDE.md)**: every engine, test option, environment variable and MCP detail. Good places to start:
  - [Studio at a glance](docs/GUIDE.md#studio-at-a-glance): every part of the window, named as in Studio.
  - [Test your own builds in Studio](docs/GUIDE.md#test-your-own-builds-in-studio): the Test panel step by step, and `run --join`.
  - [Run several phones on one PC](docs/GUIDE.md#run-several-phones-on-one-pc): several agents, **Take over** and **Hand back**.
  - [Using x86Sim](docs/GUIDE.md#using-x86sim) and [Test from source without an Apple image](docs/GUIDE.md#test-from-source-without-an-apple-image): iPhone options on Windows and Linux.
- **[Performance](PERFORMANCE.md)**: measured timings and memory use.
- **[iPhone engines on Windows](WINDOWS-IOS.md)**: how vphone-windows, x86Sim and other projects compare.

## License

Mobile Runner is available under the [MIT license](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.

Unless you state otherwise, any contribution you submit for inclusion in Mobile Runner, as defined in the Apache License 2.0, is dual licensed as above, without any additional terms or conditions.

<p align="center"><sub>Studio uses the <a href="https://github.com/vercel/geist-font">Geist</a> and Geist Mono typefaces (SIL Open Font License 1.1).</sub></p>
