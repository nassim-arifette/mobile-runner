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
  <a href="#connect-your-ai-agent">Connect your AI agent</a> ·
  <a href="#run-one-test-on-every-device">Run a test</a> ·
  <a href="#what-runs-where">What runs where</a> ·
  <a href="docs/GUIDE.md">Full guide</a>
</p>

<p align="center">
  <a href="https://github.com/nassim-arifette/mobile-runner/releases/latest"><img src="https://img.shields.io/github/v/release/nassim-arifette/mobile-runner?label=download" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Windows%20x64%20%C2%B7%20Linux%20x64%20%C2%B7%20macOS-7c6cf6" alt="Windows x64, Linux x64 and macOS">
  <img src="https://img.shields.io/badge/MCP-44%20tools-7c6cf6" alt="44 MCP tools">
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-7c6cf6" alt="License: MIT or Apache-2.0"></a>
</p>

<p align="center">
  <a href="assets/demo/mobile-runner-introducing.mp4">
    <img src="assets/demo/mobile-runner-introducing.gif" alt="Safari on an iPhone 16 and Chrome on a Pixel 10 open Wikipedia side by side in Mobile Runner while a staged Claude Code session drives both" width="100%">
  </a>
  <br>
  <sub>▶ <a href="assets/demo/mobile-runner-introducing.mp4">Watch the 52-second introduction (MP4)</a></sub>
</p>

---

## Why Mobile Runner

Testing a mobile app usually means two machines, two toolchains and a lot of switching back and forth. Mobile Runner puts the phones on one screen and one engine behind them.

- **Both platforms, one window.** Android emulators and iPhones (the Xcode Simulator on a Mac, [experimental engines](#what-runs-where) on Windows and Linux) run next to each other in **Studio**, a local web app. Tap, type and swipe, or drop an APK on an Android device (or an IPA on an iPhone VM) to install it.
- **Built for AI agents.** A single [MCP](https://modelcontextprotocol.io) server gives Claude Code, Codex, Cursor or any MCP client 44 tools to start devices, read the screen as compact UI snapshots, tap by label and run checks. Connect it through Studio and you watch each call live.
- **You stay in control.** See which agent is working on which device, follow its activity feed and **Take over** a phone with one click. While you hold a device, the agent can still look at it, but its actions there are refused until you **Hand back**. A hold lasts 30 minutes and renews while you keep using the device.
- **One test, every device.** Write a scenario once and run it on up to eight devices in parallel, with live progress, a screenshot of each device and a report of the run.
- **Local and private.** Everything runs on your computer. Studio listens on `127.0.0.1` only, and every action needs a secret created for that session.

## A quick tour

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-side-by-side-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/studio-side-by-side-light.png">
        <img src="assets/screenshots/studio-side-by-side-light.png" alt="Studio with a Pixel and an iPhone side by side, each showing the same web page" width="100%">
      </picture>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-take-over-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/studio-take-over-light.png">
        <img src="assets/screenshots/studio-take-over-light.png" alt="A device under manual control after Take over: the card says the agent's tap was blocked and offers Hand back" width="100%">
      </picture>
    </td>
  </tr>
  <tr>
    <td><b>Side by side.</b> Compare Android and iPhone at a glance. Click a screen to tap it, or type with your keyboard.</td>
    <td><b>Take over.</b> Use a device yourself while an agent works. Its actions there are refused until you click <b>Hand back</b>.</td>
  </tr>
  <tr>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-test-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/studio-test-light.png">
        <img src="assets/screenshots/studio-test-light.png" alt="The Test panel after a run: each step with its time on each device, and both devices passed" width="100%">
      </picture>
    </td>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-new-device-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/studio-new-device-light.png">
        <img src="assets/screenshots/studio-new-device-light.png" alt="The New device sheet on its Android + iPhone tab, with a memory meter and Start both" width="100%">
      </picture>
    </td>
  </tr>
  <tr>
    <td><b>Test on every device.</b> See each step pass or fail on each device as it runs, then rerun only what failed.</td>
    <td><b>New device.</b> Start an Android phone, an iPhone or both at once, or connect one that is already running.</td>
  </tr>
</table>

Studio also has a command palette (<kbd>Ctrl</kbd>+<kbd>K</kbd>, or <kbd>Cmd</kbd>+<kbd>K</kbd> on a Mac), single-key shortcuts (press <kbd>?</kbd>), light and dark themes, device renaming (<kbd>F2</kbd>), an element inspector, a memory meter when you add a device, and automatic sleep for idle devices (**Keep awake** keeps one running).

<sub>Device screens in the film and these screenshots are real captures from Mobile Runner runs: Chrome on the Android Emulator with the Pixel 10 profile (Android 17), and Safari on an iPhone 16 engine (iOS 27). The agent activity and test results are staged with a local demo backend. Wikipedia content © Wikipedia contributors, <a href="https://creativecommons.org/licenses/by-sa/4.0/">CC BY-SA 4.0</a>. Wikipedia is a trademark of the Wikimedia Foundation. No endorsement implied. Android, Chrome and Pixel are trademarks of Google LLC. iPhone, iOS and Safari are trademarks of Apple Inc.</sub>

## Quick start

**1. Get Mobile Runner.** Download the ZIP from the [latest release](https://github.com/nassim-arifette/mobile-runner/releases/latest) and unpack it. Put the executable for your system on your `PATH`: `windows-x64\mobile-runner.exe` or `linux-x64/mobile-runner`. On macOS, [build from source](#build-from-source).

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

## Connect your AI agent

**Share the devices you see in Studio.** Click **Connect an AI agent** at the bottom of the sidebar, choose your client and click **Copy configuration**. Add it where Studio tells you (for Claude Code, `.mcp.json` in your project folder), then restart the agent with Studio still open. Your agent then works on the same devices you are looking at, and Studio shows each call it makes.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/studio-agent-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/studio-agent-light.png">
    <img src="assets/screenshots/studio-agent-light.png" alt="Studio with an AI agent driving an iPhone and a Pixel side by side, and the Activity feed listing each call it makes" width="100%">
  </picture>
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

Then just ask:

> *Start an Android phone and an iPhone, install `build/app.apk` and my iPhone build, open the app on both and check that the login screen says "Welcome".*

The agent can work on several devices at the same time. Calls to different devices run in parallel, and calls to the same device keep their order. Tools include `start_pair`, `install`, `launch`, `snapshot`, `tap_element`, `tap_and_observe`, `wait_for`, `type_text`, `screenshot`, `device_logs` and `run_matrix`. List them all with `mobile-runner tools`.

## Run one test on every device

Click **Run test** (or press <kbd>T</kbd>), pick your devices and fill in the app to launch, a label to wait for, a control to tap and the result to expect. Run it, watch each device progress, and open each device's screenshot (saved on failure by default, or on every run).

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
| `mobile-runner doctor` | Show the devices and engines found on this computer, as JSON |
| `mobile-runner tools` | List every MCP tool with its arguments |

Run `mobile-runner --help` for the rest. The [guide](docs/GUIDE.md#commands) explains each command.

## Privacy and security

- **Local only.** Studio listens only on `127.0.0.1`, on a port the system picks. It answers only requests addressed to exactly that address and port, and every action needs a token created when Studio starts. The Studio page loads nothing from the internet.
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
