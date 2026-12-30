# Mobile Runner guide

This guide is the full technical reference for Mobile Runner: every engine, Studio workflow, test option, environment variable and MCP detail. To install Mobile Runner and start a first device, follow the [quick start in the README](../README.md#quick-start).

Mobile Runner lets an agent drive Android and iOS apps side by side on one computer. Studio, the CLI and the MCP server use the same Rust engine. Windows and Linux iOS support relies on experimental third-party emulators. Paths such as `tests/...`, `examples/...` and `artifacts/...` in commands are relative to the repository root.

## Contents

- [One computer, two local devices](#one-computer-two-local-devices)
- [Studio at a glance](#studio-at-a-glance)
- [Start a device group](#start-a-device-group)
- [Test your own builds in Studio](#test-your-own-builds-in-studio)
- [Compile a trusted iOS project](#compile-a-trusted-ios-project)
- [Run the same test on Android and iPhone](#run-the-same-test-on-android-and-iphone)
- [Test from source without an Apple image](#test-from-source-without-an-apple-image)
- [Android emulators and controls](#android-emulators-and-controls)
- [Pick an Android release](#pick-an-android-release)
- [Reuse a clean Android startup](#reuse-a-clean-android-startup)
- [Speed up UI reads on disposable Android emulators](#speed-up-ui-reads-on-disposable-android-emulators)
- [Exercise three public Android applications](#exercise-three-public-android-applications)
- [Using x86Sim](#using-x86sim)
- [Use an existing vphone-linux engine](#use-an-existing-vphone-linux-engine)
- [Sharing a vphone template on Windows or Linux](#sharing-a-vphone-template-on-windows-or-linux)
- [Checking vphone before startup](#checking-vphone-before-startup)
- [Commands](#commands)
- [Run several phones on one PC](#run-several-phones-on-one-pc)
- [Resource Optimization (Eco Defaults)](#resource-optimization-eco-defaults)
- [Local iOS Engine: Native Rust `vphone`](#local-ios-engine-native-rust-vphone)
- [Build](#build)

## One computer, two local devices

| Host | Android | Local iOS | App builds |
| --- | --- | --- | --- |
| Windows x64 | Android Emulator with WHPX | [vphone-windows](https://github.com/atomsprout/vphone-windows) or x86Sim inside WSL2 | APK + compatible IPA or x86Sim build |
| Linux x86-64 | Android Emulator with KVM | [x86Sim](https://github.com/x86sim/x86sim) or [vphone-linux](https://github.com/YahiaAngelo/vphone-linux/blob/main/docs/SETUP.md) | APK + compatible IPA or x86Sim build |
| macOS | Android Emulator with Hypervisor.Framework | Xcode Simulator and a local [Appium XCUITest](https://github.com/appium/appium-xcuitest-driver) process | APK + simulator .app |

For source tests on Windows and Linux, [set up isim](#test-from-source-without-an-apple-image) to exercise supported UIKit code alongside Android without an Apple image. The [CI tests](../.github/workflows/test.yml) run this pair on Linux and exercise the same UIKit counter separately in Apple's iPhone Simulator on macOS. A protocol test or an empty device list does not establish that an iOS image can boot on your PC.

Apple's [Xcode agreement, section 2](https://www.apple.com/legal/sla/docs/xcode.pdf) and [Developer Program agreement, section 2.6](https://developer.apple.com/support/downloads/terms/apple-developer-program/Apple-Developer-Program-License-Agreement-English.pdf#page=16) restrict use of its software on non-Apple hardware. Check the terms applicable to your use before preparing any images. Mobile Runner includes no Apple software. See the [Windows engine comparison](../WINDOWS-IOS.md).

1. Install a JDK (17 or later) and run `mobile-runner setup android` in a terminal to review the SDK terms. Windows also looks for a portable JDK in `%LOCALAPPDATA%\mobile-runner\jdk`. Check [hardware acceleration](https://developer.android.com/studio/run/emulator-acceleration) before the first boot. Prepare the AVD once and close it cleanly for disposable runs. Set `MOBILE_AVD` to change the default profile for setup and `start_pair`. Setup gives a new AVD the newest Pixel phone profile your command-line tools know: the Pixel 10 with Command-line Tools 22.0, which setup installs, or an older Pixel with older tools. Set `MOBILE_AVD_DEVICE` to another profile ID from `avdmanager list device -c`, such as `pixel_9`.
2. On Windows or Linux, choose [x86Sim](#using-x86sim) or vphone. On Windows, install vphone-windows from its official releases and run `mobile-runner setup ios`. The upstream project specifies a compatible Vulkan GPU with `VK_EXT_external_memory_host`, 16 GB RAM and WSL2 for image creation. Budget 150 GiB of free space for creation, plus space for Android. On Linux, [register a built engine](#use-an-existing-vphone-linux-engine) or run `mobile-runner setup ios`, follow the engine build instructions it prints, then rerun the command. On both hosts, use a prepared, powered-off VM and set `MOBILE_VPHONE_VMS` if needed. GPU and guest compatibility vary.
3. On macOS, install Xcode and an iOS Simulator runtime, Node.js and Appium, then run `mobile-runner setup ios` to check the simulator and install the XCUITest driver if missing. The driver uses loopback. Several simulators share the Appium process with distinct WDA ports and build caches. A simulator needs an app built for that simulator.
4. Run `mobile-runner doctor` to see profiles. Open `mobile-runner studio`, click **New device** and choose the **Android + iPhone** tab. Select the local AVD and the VM or simulator, then click **Start both**. To use these sessions from an MCP client, click **Connect an AI agent** at the bottom of the sidebar and copy the configuration. Its `MOBILE_STUDIO_URL` grants access to the whole fleet. Keep it private. Studio masks the token on screen until you click **Reveal token**. A terminal shows the URL. Without a terminal, for example under an MCP host with `mcp --studio`, in CI or in a pipe, Studio keeps the URL out of its output, which logs often keep. It prints its address and the path of `studio-url-<port>.txt` in `MOBILE_RUNNER_HOME` (by default `%LOCALAPPDATA%/mobile-runner` or `~/.local/share/mobile-runner`), which holds the URL. Studio makes that file readable by your account only (mode 0600 on Unix, an access list of its own on Windows) and checks this before it writes the URL. In a folder that cannot keep the file private, such as one on a FAT or exFAT drive or some network shares, Studio saves no file and says why: run it in a terminal, or set `MOBILE_RUNNER_HOME` to a private folder on a local disk. Studio deletes the file when it exits. A file left by a killed Studio holds a URL that no longer opens anything, and the next Studio started without a terminal on that home usually deletes it. A restarted Studio has a new URL, and a tab still open on the old one shows **Link expired**. Open the new URL in that tab or a new one.

For a headless client, use `{"mcpServers":{"mobile-runner":{"command":"mobile-runner","args":["mcp"]}}}` with the executable on PATH. Call `devices`, then `start_pair` once. The default names are `android` and `ios`. Studio assigns unique names, which you can read with `sessions`. Each Studio card shows its name as the agent ID, for example `pixel-1`. Renaming a device in Studio changes only its display name. The agent ID stays the same.

```json
{"avd":"MobileRunner","ios":{"path":"D:/Phones/Test-iPhone"}}
```

For a Mac replace `ios` with `{"udid":"<simulator UUID from devices>"}`. Omit `ios` when only one profile is available. If just one side fails, its sibling stays connected in Studio or MCP. Read both results before retrying only the failed side with `start_android` or `start_ios`. QMP can connect before the guest daemon is ready. Use `wait_ready` before installing on a cold VM.

On a freshly restored vphone, `apps.list` can return hundreds of apps during data migration. For a VM started by this runner, the first `wait_ready` checks the display for the observed iPhone 16 progress screen and waits for [vphoned's read-only migration check](https://github.com/atomsprout/vphone-cli/blob/2.17.1/Research/vphoned_http_api.md#L933-L955) where supported. The visual check covers raw QEMU frames with a matching layout. Other layouts and PNG-only backends rely on the guest service. Attached sessions and subsequent waits only check the app service. A successful wait does not confirm that an app is in the foreground. Verify the app with `wait_for` or `snapshot`.

The default wait is 180 seconds. For a first boot under CPU emulation, call `wait_ready` with `{"target":"ios","timeout_ms":90000}` in a bounded loop, or set a longer timeout up to 5,400,000 ms if your client permits it. On a `vphoned app service not ready` timeout, keep the same session and retry only the wait. Check a screenshot for setup prompts or a stalled boot. Each fresh disposable copy repeats any unfinished first-boot work on the template.

On machines that struggle with two cold boots, check **Start Android first** in the **Android + iPhone** tab of Studio's **New device** sheet, or add `"stagger_boot":true` to the `start_pair` arguments. This waits for Android's boot attempt to finish before starting iOS. Both sessions remain available for concurrent tests. The default still starts both at once.

Use [the local pair scenario](../examples/local-pair.json) as a template. Choose your two builds, package names and a common accessibility label. Run it with `mobile-runner run examples/local-pair.json` in a fresh process. For attached sessions, send the scenario's `run_matrix` arguments over MCP. Each target runs in order, independently. A step's `only` list selects its targets. Add `"snapshot":{}` to the matrix to see the final UI per device without another round trip to the agent.

Use `snapshot` for compact visible elements and `tap_element` for identifiers. Pass the returned tag as `previous` on a later read of the same page. An unchanged page returns only its tag and `unchanged: true`. The device is queried every time. Pages contain 80 elements by default, up to 250. Continue at `next_offset` when present. Long fields are clipped at 192 characters. A clipped label is unsuitable for exact matching. Sensitive inputs can appear in device output, so use test accounts. Android and Xcode centers are in screenshot pixels. On vphone, semantic input and snapshots require a recent guest daemon with `ui.*` and `input.paste` support. For older guests use `screenshot`, `tap` and `swipe`. For a VM booted by Mobile Runner use a passcode-free test image with `screen.unlock`. Before launching an app, Mobile Runner asks the guest to wake the display and requires confirmation that the screen is active and unlocked. No passcode is sent. Attached VMs retain manual control of their display.

Use `tap_and_observe` when you need to see the result of a tap in the same MCP call. The following arguments tap once and return the first different page, or an unchanged tag if polling expires. Supply either a label or screenshot coordinates. Set `snapshot.previous` to a recent tag from the same target, limit and offset to skip the initial read. Omit it for a fresh comparison.

```json
{"target":"ios","label":"Continue","timeout_ms":5000,"snapshot":{"limit":40}}
```

Only the selected accessibility page is compared. A change can be unrelated to the tap and a transition can still be in progress. For a required outcome use `wait_for` with the expected label. After `tapped: true`, an `observation_error` means the follow-up read failed. Inspect the device before taking another action. A zero timeout samples once after the tap. The timeout limits polling, individual device calls retain their own deadlines.

Call `stop` per target. An owned Android emulator stops. A vphone session detaches and leaves its VM running. Save its endpoint and control for `attach_vphone`. Stopping the last local Appium session releases the server. Xcode can keep the simulator booted.

## Studio at a glance

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/screenshots/studio-side-by-side-dark.png">
  <img src="../assets/screenshots/studio-side-by-side-light.png" alt="Studio with an Android device and an iPhone side by side" width="100%">
</picture>

`mobile-runner studio` opens Studio in your browser. Studio runs on this computer and loads nothing from the internet. These are the parts this guide refers to.

- **Sidebar.** **New device** (<kbd>N</kbd>) and a search field. **Running** lists the active devices. **Ready to start** lists saved AVDs, iPhone VMs and x86Sim devices discovered through **Apple simulators**, each with a **Start** button. **Connected devices** lists ADB devices that are not attached yet. The footer holds **Setup**, **Connect an AI agent**, the theme switch (system, light, dark), **Rescan this computer** and the shortcuts sheet (<kbd>?</kbd>).
- **Top bar.** The layouts **Grid**, **Compact** and **Focus**, the **View** menu (**Screen refresh**, **Spacing**, **Refresh all screens**), **Search or run…** (<kbd>Ctrl</kbd>+<kbd>K</kbd>, or <kbd>Cmd</kbd>+<kbd>K</kbd> on a Mac), **Run test** (<kbd>T</kbd>) and **New device**.
- **New device sheet.** The tabs **Android**, **iPhone**, **Android + iPhone** and **Connect**. The **Android** and **iPhone** tabs list the devices that are ready to start, then **Create a virtual device** and **More ways to start**, which holds the engine-specific options. **Android + iPhone** starts one of each. **Connect** attaches a device that is already running. A memory meter shows the free memory. When it runs low, the sheet offers **Pause other devices**.
- **Setup.** A checklist with one row per engine: Android emulator, Android over USB, iPhone VM (or iPhone Simulator on a Mac), Apple simulators (x86Sim), iOS compatibility check (isim) and iPhone via Appium. The x86Sim and isim rows appear on Windows and Linux. Each row shows Ready, Needs attention, Not checked or Unavailable. Commands have a **Copy** button. Checks run only when you click them.
- **Device cards.** Each card shows the display name, the agent ID that agents and scenarios use (for example `pixel-1`) and the screen. Click the screen to tap it. The toolbar has the hardware keys, pause and a screenshot button. The **More actions** menu groups the app actions (install, launch, reload), the inspection tools (**Inspect on screen** (<kbd>I</kbd>), **Show element list**, **Device logs**), **Take over** and **Hand back**, **Pause other devices**, **Keep awake**, **Rename** (<kbd>F2</kbd>) and the stop action. The stop action is named after what it does, for example **Stop emulator**, **Disconnect device**, **Stop simulator** or **Stop and discard copy**. Use **Install from file…** or drop an APK on Android or a compatible IPA on an x86Sim or iPhone VM card. Choose **Install on selected devices…** to pick more recipients.
- **Test panel.** Opened by **Run test**. The **Test** tab builds and runs one test on several devices. The **Runs** tab keeps the last 10 runs of this window. See [Test your own builds in Studio](#test-your-own-builds-in-studio).
- **Connect an AI agent.** Opened from the sidebar footer. The **Connect** tab gives the MCP configuration for Claude Code, Codex, Cursor or another client, and a prompt to check that it works. Once an agent is connected, the footer row reads **AI agent** and the **Activity** tab lists its calls. See [Run several phones on one PC](#run-several-phones-on-one-pc).

Studio keeps display names, the theme, the layout, the preview rate and the guided test fields in `studio-prefs.json` in `MOBILE_RUNNER_HOME`. It never stores the session token there.

## Start a device group

Click **Device groups** on the empty stage, or choose **Run test → Device groups** when devices are already running. You can also search for **Device groups** in the command palette with **Ctrl+K** or **⌘K** on Mac.

AVDs provide reusable Android templates. For Apple devices, **List devices** reads the actual x86Sim inventory, which may start WSL. Choose a separate powered-off profile for each job. Firmware profiles have a different memory budget and can only start individually. A group also excludes an active iPhone and Watch pair configured to start and stop together. To use one of them independently, turn off joint startup in the x86Sim pair settings first. See [Using x86Sim](#using-x86sim) to create profiles or install a missing runtime.

1. Choose an Android template and the number of copies, or **No Android copies**. Each Android copy uses a private, disposable writable layer. Each x86Sim profile persists its own installed apps and data after shutdown. Use dedicated test profiles.
   - **Android graphics and display** lets you override the renderer and display scale for this group. Start with the preset. Host graphics can move work and memory to the GPU. Smaller screens change coordinates and can affect layout.
   - To reuse one setup, install the app on a dedicated x86Sim test profile, stop it, then choose **List devices → Copy a test profile**. Choose the template and a unique name. This copies all apps and data once, including any accounts. Use a template without credentials. Each copy can take as much disk space as the original. Select the new profile explicitly to include it in a test. For a single app on a subset of devices, use **Install on selected devices** instead.
   - For selected x86Sim profiles, **Check shared code** lists matching pre-translated code builds and the amount of code reported by x86Sim. It neither compiles code nor boots a device. Matching code is eligible for reuse. Use **Measure selected devices** on live sessions for resident memory.
   - With a selected x86Sim profile, **x86Sim memory** can use the saved setting, request a soft 3 GiB target per profile or keep launcher defaults for this group. A soft target does not cap the memory used by WSL.
2. **Check capacity** reads current host memory without starting any devices. The estimate checks the selected group in order and leaves space for earlier guests to become active again. Windows can temporarily shrink their working sets while new devices start. Windows checks both physical RAM and commit headroom. **RAM to keep free** defaults to 768 MiB. The runner checks before each boot. When a live group's newly started device leaves too little memory, the runner waits up to four seconds for startup allocations to clear. If memory stays low, it releases only that new device and skips equal or larger requests in the same group. The operating system can allocate additional memory later. Leave more space for heavy apps.
   - **Wait between starts** applies to live groups with at least two devices. It gives earlier devices time to release RAM or bring the x86Sim host back below its load limit. The group shares one delay budget of 4 seconds by default. Choose 15, 30 or 60 seconds to give it more time. **Don’t wait** skips this delay. It keeps both the reserve and the separate four-second check after boot. This setting does not change saved tests.
   - **When idle** applies to live groups. By default each device pauses after 20 seconds without an action, or after the runner's `MOBILE_IDLE_PAUSE_SECS`. This includes devices that are ready while the others still start. The card shows **Sleeping** over the last screen, and the next action wakes the device. A paused app does not run, so messages, notifications and timers wait until then. Choose **Stay awake** for apps that must keep working in the background, or check **Keep awake** on one card. Studio remembers your choice.
3. **Start live group** boots one device at a time and leaves successful devices on the stage. A refused start leaves other sessions alone. When the button changes to **Retry 1 failed start** or shows a larger count, the memory check and the next start apply only to those failed targets. A retry checks the reserve and device availability again. Changing the group settings clears that selection. If a shutdown was uncertain, inspect the devices before trying again. Check the actual number started, then control each card, change **Keep awake**, or stop devices from their menus. An Android copy loses its changes on stop.
4. To run a test on temporary workers, use **Run on … devices** instead. The runner starts each worker, executes its steps and stops it, including after a failed test. **Parallel tests** bounds overlapping workers. Device groups default to one worker. Existing live sessions default to eight. A queue of 64 jobs can run on a much smaller machine.

Compact startup uses a cold boot, a smaller display, two virtual CPUs, software rendering and one Mesa worker. On the tested AOSP automated test device images, Android 11 starts with 512 MiB and Android 15 with 640 MiB. Other ATDs default to 768 MiB and ordinary images to 1 GiB. API 37 and newer use at least 4 GiB. Increase guest RAM for a heavy app or an unreliable launch. [Android Test Devices](https://developer.android.com/studio/test/managed-devices) omit services and hardware rendering. A blank ATD screen can still expose working controls in **More actions → Show element list**. Choose a regular Google APIs image for visual tests. Quick Boot is optional and needs a valid snapshot with compatible hardware settings.

When you start several Android emulators, the SDK chooses the first 16 [console and ADB port pairs](https://developer.android.com/studio/run/emulator-commandline). When this runner holds all 16, it can request free pairs from 5586/5587 through 5680/5681 for read-only copies. The child must confirm the assigned port before the runner uses it. Keep the [ADB server](https://developer.android.com/tools/adb) running throughout the test. Its default discovery scan can miss the extra devices after a restart. Available memory and app readiness still limit the group size.

### Share Android startup memory

Use a dedicated clean test AVD. A snapshot can retain installed apps, sign-ins and app data. Every new copy starts from that state. Leave personal devices out of this workflow.

If you [move an AVD](https://developer.android.com/tools/avdmanager) to another local directory, keep the SDK’s `.ini` registration. Mobile Runner reads the screen size and Quick Boot state from the absolute `path` in that file. A stale copy beside the registration can have a different screen size and prevent restoration.

The **Snapshot** label covers two storage formats. A `ram.img` image can back shared pages. A serialized `ram.bin` restores each copy into separate RAM. Choose Quick Boot explicitly for a serialized snapshot. The runner keeps automatic restoration and Windows startup trims limited to templates with a RAM image. Studio reports the format in `avd_details[].quick_boot_file_backed`. The emulator decides whether a particular restore succeeds.

1. In the Android launch settings, choose the test AVD and **Compact · Quick Boot**. Turn off **Disposable copy** for this one start. Keep the display, graphics, CPU and RAM settings you will use later.
2. Wait until Android is ready and **Stop** this template cleanly. The SDK can save the startup state on exit. Refresh the device list.
3. In **Device groups**, pick the same template marked **Snapshot** and **Compact · Quick Boot**. Check any memory warnings. Select a copy count and use **Check capacity** before starting the live group.
4. **Measure selected devices** again after opening the app. A successful file-backed restore can share read-only pages across copies. A write gives that guest its own page. With busy apps, the share may shrink. A saved snapshot is no guarantee of a successful restore or a given RAM saving.

On Windows or Linux, select at least two disposable Quick Boot copies of one template. **Measure selected devices** can show how many MiB are marked shared at the same offsets in the startup image on every selected device. Look for **Quick Boot overlap** in the before and after comparisons. The count includes system pages. It cannot tell how much RAM one APK saves. If a copy cold-boots, the mappings change during the check or the host cannot verify the full image, Studio leaves this figure out.

On Linux the readout requires a complete file-backed mapping in each owned emulator process. The SDK may disable that feature. A serialized snapshot can still speed up a launch without sharing that RAM. Use [the Android checks](MCP-IMPROVEMENTS.md#device-groups-and-selective-installs) for the group measurement rules.

Use a separate template for other memory or display settings. If the SDK cannot restore a device, start a clean test AVD with **Compact · Cold boot**. Do not delete a personal snapshot while troubleshooting.

For repeated tests of one build, you can install the test APK on a separate writable template before saving it in step 2. Every copy will inherit that build and any data already present. To install on only some running devices, start from a clean template and choose **Install on selected devices** instead.

When restoring several disposable copies, ADB can disconnect an earlier copy’s instrumentation reader. On Quick Boot, Mobile Runner can reconnect it once per request. A later interruption can be handled on a later request. The runner checks that it owns the emulator and the installed reader still matches the original APK. A lost connection during a snapshot or an exact-label wait can trigger one new read within the remaining time. It never resends an input after a lost reply. If delivery is uncertain, check the current screen before acting again.

### Count verified shared RAM on Linux

In **Device groups**, select three or more copies of one Android 11 or 15 AOSP ATD. Use **Compact · Quick Boot** with the preset settings and a matching file-backed RAM image. Leave the iOS selection empty. If Studio offers **Count verified shared RAM**, you can enable it for this live group.

**Check capacity** shows how many copies fit before measuring any shared pages. **Start live group** can admit more. When the initial estimate runs out, Mobile Runner measures the earlier copies before each additional start. It counts at most half the savings from pages that remain shared by every copy. It still checks the full boot cost and **RAM to keep free** against current host memory.

Leave the option off for unpredictable workloads. A guest that writes a shared page needs a private copy. After installation, run your app on every device and measure the group again. Mobile Runner does not enable experimental emulator features or convert existing snapshots.

### Trim Windows copies at startup

In **Device groups**, select one prepared Android 11 or 15 AOSP ATD, **Compact · Quick Boot** and the preset settings. On Windows, choose **Trim each copy after boot**. You can also select x86Sim profiles in the same live group. Only the restored Android copies are trimmed. Each x86Sim profile keeps its own launcher estimate. Use it for small, measured workloads. The option starts unchecked and applies only to **Check capacity** and **Start live group**. Changing to an incompatible configuration clears the check.

The live preview allows 320 MiB of resident RAM for each earlier Android 11 copy or 384 MiB for Android 15. Every boot still needs its full startup allowance and the requested host reserve. The group also budgets 1,152 or 1,280 MiB of Windows commit per copy, respectively. If the runner cannot verify that the expected RAM file is mapped and trim the owned job, that copy keeps the usual 640 or 768 MiB resident allowance. Studio reports how many copies were trimmed. A trim can slow down the next actions and the working sets can grow again.

Verify your own app before increasing the group size. Use **Measure selected devices** after opening it and after repeating representative actions. Reduce the count or increase **RAM to keep free** if interactions slow down or commit headroom gets tight.

### Trim memory on running Windows emulators

Use **Run test → Live sessions** and check only the managed Android emulators you want to keep active. Open the app and exercise its main screen first.

1. Choose **Trim Windows working sets** once. Studio takes a baseline and asks Windows to release resident pages from the selected emulator jobs. The devices keep running. Check each outcome before doing anything else.
2. Run the normal workload again. Choose **Measure selected devices** with the same selection to compare memory with the baseline. A measurement immediately after trimming can overstate the improvement. Pages can return and the next actions can take longer.
3. Check both free host RAM and private commit before starting more copies. Trimming leaves the group’s startup limits unchanged.

This option requires a private Windows job per emulator. It is unavailable on attached sessions, USB phones and Apple devices. Use a separate selection for those devices.

### Install one build on selected devices

From a device menu, choose **Install on selected devices…**. Only that card starts checked. You can also open **Run test → Live sessions**. Check only the recipients. Expand **Install one app on selected devices**, choose an APK or IPA, then click **Install on … devices**. You can also search for this action with **Ctrl K**. Use an APK for Android or a compatible IPA for x86Sim or vphone. A file can be up to 256 MiB.

When two or more live devices support the file type, **Select by count in list order** can replace the checks with the first N matching recipients. For example, choose an APK and **First 3 Android devices** to skip iPhones in a mixed group. The choice changes the checks only once. Review them and adjust any individual devices before clicking install. A new or restarted device is never substituted for an earlier selection.

Studio uploads the file once and streams it to a temporary host file. By default, each selected guest installs it separately. The results list names each recipient. An installation failure on one device does not roll back earlier successes. Check the list before retrying. Unselected devices keep their existing apps. Profiles that use the same OS image still keep app data separate.

To leave an identical Android app running, choose the APK and enter its package ID in **Skip identical APKs for this package**. Studio compares the selected file with the currently installed single APK on each checked device. **Identical APK · unchanged** means that device skipped the install. A missing, different, split or unreadable APK follows the usual install path. Changing the file clears the package field. Leave it empty to reinstall everywhere in the selection. Apple installs always use the usual path.

To expand a group from two devices to three, choose the same APK again. Select **First 3 Android devices** and check the names. The count menu returns to **Use checked devices** after updating the checkboxes. Enter the package ID again and send the file. If both earlier installations match, only the third device installs it. Selecting just two devices on a later upload leaves the third installation in place.

On emulators started by Mobile Runner, a short ADB interruption can delay a package check. The runner checks the original emulator process before each read. A lost connection never causes a second install, launch or tap.

For an installation comparison, enable **Compare RAM before and after install** before sending the file. Studio samples the same selected sessions twice, then shows the change in proportional memory. If both readings include a breakdown, it also compares private memory and each process's share of common pages. The comparison includes every selected device even if an installation fails. The app is not launched. Other activity can also affect the difference. A failed measurement never retries an installation.

On Windows, **Private commit** shows how much private memory the system has committed for the device's processes. A pause can shrink the resident working set while leaving most of this commitment in place. Treat it as a separate limit. Adding it to resident RAM would double count memory. The `sessions` tool includes `private_commit_mib` in a device sample when available and in the selected total only when every device has a reading.

To check where the app went, open **Check an app on selected devices** in **Live sessions**. Enter the exact Android package or x86Sim bundle ID and choose **Check app**. You can include a control device that did not receive the upload. A check never installs, opens or resumes anything. It shows installation status, process state and available memory readings. A paused device is skipped.

After a group APK upload, **Compare with** shows the file name and the beginning of its SHA-256 digest. Check this box and choose **Check app** to compare the entire installed APK with the upload, even if two builds have the same version. The check is optional because reading a large APK can affect memory measurements. It runs only for selected Android devices. **Different APK** means the bytes differ. A split installation, a blocked read or an app replacement during the check can make the comparison unavailable. The receipt is kept in this tab until another group upload or a reload.

Android reports the main process's proportional memory inside the guest, plus its swap where available. x86Sim reports resident process memory, which can count shared pages more than once. Both views overlap the device memory figures. Avoid adding them to the host total.

Click **Measure selected devices** for a one-time estimate of their combined memory use. The count shows how many selected sessions returned a proportional reading. Separate GPU helpers are excluded. On x86Sim, this action requests private and shared page counts from Linux. WSL uses its own Python 3 interpreter when available. If Linux cannot verify the phone or read every process, the launcher estimate remains visible without a breakdown. Open a device's **Performance** panel to inspect memory. Where the operating system reports it, the panel shows private resident pages, shared resident pages and the proportional total. Shared pages can include libraries used by other processes on the host. Adding the shared value from every device would double-count pages. See [memory accounting and measurements](../PERFORMANCE.md#device-group-measurements).

For x86Sim on Linux or Windows with WSL, select at least two running test profiles and click **Measure selected devices**. The optional Linux Python probe checks which translated code, index and prelude pages are resident at the same file offsets on every selected phone. A missing reading means the comparison was unavailable. A zero means the comparison completed and found no common resident pages. This is separate from **Check shared code**, which compares prepared files before starting devices. Both checks exclude app data. A result marked **SpringBoard only** means the full comparison was unavailable. The displayed value counts common translation pages in the home screen process on every selected device.

For a dedicated group testing a lightweight foreground app, use the [optional density preset](../setup/x86sim/README.md#a-density-preset-for-small-foreground-apps) with x86Sim 0.22.0, 0.22.1 or 0.23.0. Look for **Density preset** on the start screen or under the low-RAM estimate in **Device groups**. The preset shortens background lifetimes, limits speech services and reduces logging. Return to the regular profile to test those features.

On supported Linux and WSL devices, **KSM mappings** count pages merged by the Linux kernel across processes. Several processes on one phone can use the same page. This figure counts each mapping and cannot tell how much RAM two installations save. **Proportional swap** tracks pages in swap separately. If RAM falls while swap rises, check the response time before adding more devices.

For agents, see [device groups and selective installs](MCP-IMPROVEMENTS.md#device-groups-and-selective-installs).

## Test your own builds in Studio

1. Start one or more local devices. Click **Run test** in the top bar, or press <kbd>T</kbd>, to open the Test panel. Under **Live sessions**, select up to 64 targets. The first eight are selected by default.
2. Under **Apps**, choose **Installed app** or **Local build** for each platform. Supply the Android **Package name** and/or the iPhone **Bundle ID**. For a local build, give the **APK file** or the iPhone **Build** path. Use absolute paths when possible. For per-device builds or more actions, open **Advanced** and switch the **Step editor** to **JSON**.
3. If you select an iPhone VM (vphone), set **Wait for the iPhone VM to be ready**: how long to wait for its app service before installation (1–90 minutes, default 10). The test proceeds as soon as the service is ready. Under **Steps**, optionally enter a label in **Wait for**, a control in **Tap** and a result in **Expect**. For the counter example use `Count 0`, `Count 0`, then `Count 1`. Each label wait allows 30 seconds. Only the expected label verifies the outcome.
4. Under **Evidence**, choose when to save **Screenshots and step timings** (**On failure**, **Every run** or **Off**) and whether to **Include device logs**. Then click **Run test** (<kbd>Ctrl</kbd>+<kbd>Enter</kbd>). Each device shows its current step while the test runs. Each target stops at its first error. Other targets continue. The results list failed devices first, with their screenshot when one was saved. Use **Copy path** to locate the report, and **Rerun failed** or **Run again** to repeat the test. **Copy scenario**, at the bottom of the form (**Edit test** returns to it from the results), copies the same test to the clipboard as JSON. Save it as a file, for example `test.json`.

To run the copied test on the existing sessions, set `MOBILE_STUDIO_URL` in the calling process to the full local URL, including the secret fragment. It is the `MOBILE_STUDIO_URL` value in the configuration that **Connect an AI agent** copies. Keep it private. Run `mobile-runner run --join test.json`. The client reads the scenario locally and Studio resolves any relative build paths. The sessions remain available unless the scenario calls `stop`. The CLI writes the matrix result before exiting with an error on a failed assertion. After a lost connection inspect the device before retrying an action.

For an Android APK, the guided test waits up to 60 seconds for the package manager before installing. The iPhone keeps its own readiness budget. The copied scenario retains both waits. Joined CLI and MCP calls allow time for them, including inside a matrix. Check the deadline in your MCP client too. A client timeout can leave the test running in Studio.

### Check Android before installation

On a newly started emulator, `start_android` already waits for Android to report boot completion. When background services can lag behind, use this read-only step in a scenario, or pass its arguments to the MCP tool of the same name.

```json
[{"name":"wait_ready","arguments":{"target":"android","android":"package_manager","timeout_ms":60000}}]
```

The check requires boot completion and a successful lookup of the Android framework APK on the selected device. Use `"android":"foreground"` to also require two consecutive observations of the same focused window. This stricter check can time out on images that hide window details. It does not assert which app is open. Use `wait_for` for the expected control after launch. Omitting `android` keeps the existing behavior on Android. In a matrix, pass targets to `run_matrix` and use the step's `only` array to select specific targets.

For MCP clients, use `run_matrix` with the copied arguments. The optional `evidence` object accepts `{"when":"failure","logs":false}` (the guided default) or `{"when":"always"}`. Omitting it disables both file output and per-step timings. A successful failure-only run creates no directory. Otherwise the response includes `report` pointing to `reports/run-*/report.json` inside `MOBILE_RUNNER_HOME`, by default `%LOCALAPPDATA%/mobile-runner` or `~/.local/share/mobile-runner`. Each selected target gets a PNG and optional log under the same session lock. Check `report_error`, `screenshot_error` and `log_error` separately from the step result. Step durations exclude evidence collection.

Treat reports as private. Screenshots, diagnostic errors and logs may contain sensitive information. The JSON file omits step arguments and accessibility snapshots. Logs are off by default. To inspect recent output directly call `device_logs` with `target` and optional `lines` (default 80, up to 1000 lines and 64 KiB). Android logcat and Appium syslog can include other apps. Appium may consume buffered entries. isim exposes the last launch's stdout and stderr. x86Sim reads the most recent launch request without relaunching the app. vphone samples two seconds and requires the executable name in `process` or `evidence.process`.

## Compile a trusted iOS project

Run `mobile-runner build-ios ENGINE PROJECT [--scheme NAME]` in a terminal. The compiler can execute project scripts, fetch dependencies and use your developer account. Build only sources you trust. Studio and MCP do not execute project build phases. They use the resulting bundle. The command needs Python 3.8+ in the compiler environment. It streams compiler messages to stderr and writes one JSON result to stdout on success.

| Engine | Example from the repository root | Build environment |
| --- | --- | --- |
| isim | `mobile-runner build-ios isim tests/counter-ios/counter.xcodeproj` | Linux or WSL2, isim 0.36.0 and LLVM 21 including clang, ld64.lld and llvm-nm. This uses the independent SDK. |
| xcode | `mobile-runner build-ios xcode tests/counter-ios/counter.xcodeproj --scheme counter` | macOS with Xcode selected. Produces a Debug app for the iOS Simulator. |
| x86sim | `mobile-runner build-ios x86sim tests/counter-ios --scheme counter` | Linux or WSL2 with a separately configured [x86Sim development toolchain](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/BUILDING-APPS.md), SDK and permission to use them. This calls `x86sim dev build` on a project **directory**. |

For isim or Xcode pass a `.xcodeproj` or `.xcworkspace` directory. The scheme defaults to its stem. Use `--scheme` if the names differ. Mobile Runner reuses per-project, per-scheme build directories under `MOBILE_RUNNER_HOME/builds`. For Xcode the expected output is a single app under `Build/Products/Debug-iphonesimulator`. x86Sim manages its own output. On Windows, keep sources and products on a drive mounted into the selected WSL distribution. The command reports a Windows path. To use the prepared user-local LLVM installation in WSL, the isim build helper also looks under `~/.local/opt/isim-llvm21/usr`.

In Studio's Test panel, choose **Local build** for the iPhone and paste the complete JSON into **Build**. Studio fills in the path and **Bundle ID** and checks the selected engine before starting the test. For a CLI or MCP agent, use the result's `path` as `install.path` and `id` as `launch.id`. A successful build alone does not establish that the app runs. The CI jobs install the generated [counter project](../tests/counter-ios/counter.xcodeproj) on isim and Xcode and verify the resulting UI.

## Run the same test on Android and iPhone

The [paired counter](../examples/pair-counter.json) installs two native builds with the same application ID, waits for **Count 0**, taps it and requires **Count 1** on both devices. The CLI writes one screenshot per target. On a Mac with a disposable Android 15 AVD, an Android SDK in `ANDROID_HOME` with platform 35 and Build Tools 35.0.1, Xcode, a compatible iPhone simulator (iOS 17+) and the local XCUITest driver, run from the project root:

```bash
COMPILE_SDK=35 BUILD_TOOLS=35.0.1 bash tests/counter/build.sh
bash tests/counter-ios/build.sh
target/release/mobile-runner run examples/pair-counter.json artifacts/pair
```

With more than one available iPhone Simulator, set `ios.udid` in the first step to pick one (`mobile-runner doctor` lists their UDIDs). Otherwise `start_pair` stops with "multiple iOS Simulators". For x86Sim, select `ios.x86sim` and supply a compatible simulator build. For vphone, select `ios.path` and substitute a compatible development IPA. Match the accessibility labels and build IDs in the scenario. Each engine has different build requirements.

The macOS CI job packages the same UIKit counter for vphone in the separate
`counter-iphoneos-arm64` artifact. To rebuild with Xcode installed, run
`python3 tests/counter-ios/build_vphone.py`. On any host, check the downloaded
fixture with `python tests/counter-ios/build_vphone.py --verify artifacts/counter.ipa`.
The verifier checks the bundle and Mach-O platform. The IPA has no provisioning
profile and is intended only for the test VM. Building it does not exercise iOS.

For slow ARM64 translation, set `MOBILE_VPHONE_LAUNCH_TIMEOUT_SECS=210` on
the runner that owns the session. This controls the wait for one `apps.launch`
reply (1–300 seconds, default 90). Screen preparation has its own timeout.
Inspect the display if a reply times out. The runner never repeats the launch.

On a prepared Windows or Linux host, install Pillow in a Python 3.10+ environment.
Put the two test builds in `artifacts/counter.ipa` and `artifacts/counter.apk`.
Start with an idle, powered-off raw vphone template and a working Android AVD.
Choose an unused output directory for each run.

```bash
python tests/pair_vphone.py target/release/mobile-runner --phone /path/to/phone --out artifacts/vphone-pair-01
```

On Windows, append `.exe` to the runner path. The test pauses the iPhone only
while Android starts and loads its counter. On resume, the driver probes
the iOS app service before using the displayed frame. Both sessions must be
running when the test checks both zeros, sends one matrix tap per device
and checks both ones. The pixel reader recognizes only this demo's button and
digit shapes. A successful response to an input command alone cannot pass.
The directory keeps four original PNGs and a JSONL timeline. The test rejects
identical frames across devices and resolution changes within one session.
Windows idle sleep is inhibited during the run. Closing a laptop lid can
interrupt the test. After 75 minutes the driver requests shutdown and gives
the runner one minute to clean up. Forced termination can leave temporary
files behind. Check the timeline for a timeout before starting another run.

To check the two real local emulators together on a Mac with a configured Android SDK, an accelerated `MobileRunner` AVD, Appium XCUITest and a stopped disposable iPhone Simulator, run these commands from the repository root. Adjust the Android SDK versions for your installation.

```bash
COMPILE_SDK=35 BUILD_TOOLS=35.0.1 bash tests/counter/build.sh
bash tests/counter-ios/build.sh
IOS_TEST_SCREENSHOT=artifacts/pair/ios-simulator.png MOBILE_ANDROID_ACCEL=on \
  python3 -u tests/ios_simulator.py target/release/mobile-runner artifacts/counter.app \
  --pair-android artifacts/counter.apk
```

The test uses the same MCP process for both devices. It staggers the cold boots, runs the test in parallel, requires two verified counters and saves both screenshots. Hosted [Apple Silicon runners](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#limitations-for-arm64-macos-runners) cannot provide nested virtualization. The CI matrix uses a separate Intel Mac with an Android 10 AOSP guest for this pair. On a constrained Mac, set `IOS_TEST_PREBOOT=1` to complete the selected simulator's first-boot migrations before starting Android. Linux CI tests two Android 15 guests, then Android 17 alongside isim.

On the Intel CI host, `IOS_TEST_REBOOT=1` reboots the migrated test simulator before attaching XCTest. A headless local session running XCTest from `MOBILE_WDA_PREBUILT` without `MOBILE_WDA_INSTALL=1` gives the first launch up to eight minutes. It skips the separate simulator log stream. The Appium server log and Xcode output remain available through `MOBILE_APPIUM_LOG`. The two-device test still requires both counters and screenshots.

Use `run_matrix` for repeated checks. On Android, a successful `wait_for` and an immediately following `tap_element` on the same label share the UI hierarchy. [Measurements and reproduction](../PERFORMANCE.md#android-on-windows-with-whpx).

Request a matrix `snapshot` to see the screen that satisfied the last applicable step on each target. A final `wait_for` or `tap_and_observe` with `expect` projects that screen using the matrix's own filter, pagination and `previous` tag. Android and x86Sim also reuse a final label wait. For a change-only `tap_and_observe`, use the same filter, offset and limit on both the action and the matrix to avoid another read. A later gesture invalidates the observation. A separate `snapshot` call always reads the device again.

### Wait for an Android button to settle

For controls that move or appear disabled during startup, check **On Android, wait until the tap target is clickable and stable for 400 ms** under **Steps** in Studio's Test panel. It waits for a clickable target with stable bounds for 400 ms. In a mixed test this applies only to Android. The same check works in CLI scenarios, the Test panel's JSON step editor and MCP. For example, use these steps inside an Android matrix.

```json
[
  {"name":"wait_for","arguments":{"label":"Save","actionable":true,"stable_ms":400,"timeout_ms":10000}},
  {"name":"tap_element","arguments":{"label":"Save"}},
  {"name":"wait_for","arguments":{"label":"Saved","timeout_ms":10000}}
]
```

`actionable` checks the first visible match. It must be enabled and clickable or lie inside an enabled clickable ancestor at the tap point. `stable_ms` checks the same package, resource ID, class and nonempty bounds across observations. It can also be used alone for a non-interactive label. A missing target or a missing accessibility root restarts the interval. Use a value below the wait timeout. Omit both options for a normal visibility check. When writing mixed-platform JSON, restrict these Android steps with `only`.

The runner sends one tap. A background operation could still be running, or an overlay could intercept the tap. Always check the expected outcome after the action.

For Android text entry, use `wait_for` with `focused: true` and the input field's resource ID **after** tapping the field. This checks input focus on the enabled field itself. Combine it with `stable_ms` while the keyboard opens. Check the exact text before submitting a form. For example, the [Notes scenario](../examples/real-android-apps.json) checks the title before saving and again after reopening the note.

## Test from source without an Apple image

The [isim project](https://github.com/kolabs-dev/isim/tree/v0.36.0) implements part of UIKit and SwiftUI on Linux x86-64. Mobile Runner supports isim **0.36.0** on Linux and Windows via WSL2. It runs trusted apps compiled against the independent isim SDK. It cannot validate an Apple device IPA, signing, a real iOS installation or exact rendering. It runs code with your Linux user permissions. Use your own trusted builds.

1. Review the [Linux x86-64 release](https://github.com/kolabs-dev/isim/releases/tag/v0.36.0). Run `mobile-runner setup isim` on the host. On Windows this uses the default WSL2 distribution unless you set `$env:MOBILE_ISIM_DISTRO = 'MyDistro'` first. The Linux environment needs Bash, Python 3.8+, glibc 2.35+, fontconfig, a sans-serif font, curl and standard archive tools. The installer verifies SHA-256, checks shared libraries and saves the executable path and distribution in the runner's `isim.json`. It doesn't require root or install Apple software. For offline setup pass the host path to the release archive after `setup isim`. To use another installation, override `MOBILE_ISIM_BIN` with its absolute Linux path.
2. With LLVM 21 or later in Linux, run `MOBILE_ISIM_BIN="$HOME/.local/lib/isim/0.36.0/bin/isim" bash tests/counter-ios/build-isim.sh` for the Objective-C sample. On Windows run it from your mounted project directory inside WSL2. Use the resulting Windows directory path when calling the Windows runner.
3. In Studio, click **New device**, open the **iPhone** tab and choose **More ways to start → Run an iOS compatibility check**. Pick a **Simulated iPhone model** and click **Start**. In the device's **More actions** menu, use **Install app** with the `artifacts/isim/counter.app` directory, then **Launch app** with `org.example.mobilercounter`. The app appears once launched. Each target has private temporary data and runs one app at a time. Stop the target to discard its data. Animations are disabled for automation.

For MCP send `{"ios":{"isim":"iphone15"}}` to `start_pair`, or `{"isim":"iphone15"}` to `start_ios`. The `install` call registers a path for the session. Keep the directory available until launch. Use `wait_for`, `snapshot`, `tap_element`, `tap_and_observe`, gestures, `screenshot` and `stop` as usual. The adapter rejects command separators in typed text. For CLI tests select this engine in the paired counter example and set the iOS build path to the isim output.

Reproduce the two-target test after building the APK and the isim app:

```bash
python3 -B tests/isim.py target/release/mobile-runner artifacts/isim/counter.app --pair --apk artifacts/counter.apk --out artifacts/pair
```

Omit `--pair --apk artifacts/counter.apk` to exercise just the isim app. The same UIKit source builds with Xcode for the separate Apple Simulator test.

## Android emulators and controls

Open **Android emulators** in the sidebar. The panel uses the SDK installed on this computer.

1. **Devices** lists local hardware profiles by family, including phones, tablets, foldables, resizable displays, Wear OS, TV, Automotive, desktop, XR and AI glasses when available. Choose an installed system image, enter a unique name and click **Create emulator**. The SDK checks whether the profile and image can be combined. A profile alone does not establish support for boot, graphics or sensors.
2. **Images** queries [SDK Manager](https://developer.android.com/tools/sdkmanager) on demand. Filter by family and architecture. The picker defaults to the host ABI. Preview and canary builds can be included explicitly. Review the exact SDK package before confirming a download. Downloads may use several gigabytes and require accepted SDK licenses. Installed images remain available through **Devices** when offline.
3. **Launch** selects a saved virtual device or attaches to a connected ADB serial. Configure the GPU, Vulkan, cores, RAM, display scale, virtual camera, sound and Quick Boot for this launch. **Disposable copy** keeps changes off the original virtual device. Turn it off to persist changes. Choose **Open native emulator window** for the Android Emulator's Extended Controls. The default headless launch keeps audio off.
4. **Controls** or the wrench on a running card opens controls for one session. Studio shows guest memory, CPU, uptime, processes, resolution and battery while the panel is visible. Values depend on guest permissions. Stop or pause ends sampling for that device. Use the directional keys for TV, the wheel for Wear OS rotary input on supported images and the fold buttons for folding hardware.

**Inspect** includes logcat, network conditions, accessibility, WebView diagnostics and performance. To inspect web content interactively, open `chrome://inspect/#devices` in Chrome with a debuggable WebView. **Device** includes hardware keys, features, GPU, simulated battery, calls, SMS, fingerprint, sensors, GPS, resource limits, snapshots and pairing. Use **reset** to remove a display size, density or posture override. Controls that change settings can persist on a physical device or a writable emulator.

Use **Pair → Show both in Studio** to bring up a second emulator. Complete Wear OS pairing in the [Android Studio pairing assistant](https://developer.android.com/training/wearables/get-started/connect-phone). It requires a phone with Google Play and Android 11 or later. Use writable instances when pairing needs to survive a restart.

**This browser** offers PNG download, sharing a single screenshot through the browser's share sheet where supported, keyboard and pointer settings and silent preview recording. Recording uses the visible preview resolution for up to two minutes. Leaving the view stops and saves it. For native recording, open the emulator window or use the SDK tools.

### Android automation

`device_catalog` lists local profiles and exact installed packages. `android_images` with no arguments queries the online catalog. To install, supply `install` with a single exact SDK system image package. Use `create_android_avd` with `name`, `device` and an installed `package`, or use the existing API and variant form below.

The following scenario assumes an existing AVD named `MobileRunner`. Call `android_action` with `action` set to `list` to get each supported control's `inputSchema` without resuming a paused emulator. Pass the fields for one control in `arguments`. The older `value` string still works by itself. The emulator console is unavailable on physical devices.

```json
[
  {"name":"start_android","arguments":{"target":"demo","avd":"MobileRunner","read_only":true,"options":{"gpu":"auto","cores":2,"memory_mb":4096,"scale":0.75}}},
  {"name":"android_stats","arguments":{"target":"demo"}},
  {"name":"android_action","arguments":{"target":"demo","action":"list"}},
  {"name":"android_action","arguments":{"target":"demo","action":"battery","arguments":{"percent":35}}},
  {"name":"android_action","arguments":{"target":"demo","action":"gps","arguments":{"latitude":48.85,"longitude":2.35}}},
  {"name":"stop","arguments":{"target":"demo"}}
]
```

For direct SDK access in the local terminal, use `mobile-runner android adb devices -l`, `mobile-runner android emulator -help-all`, `mobile-runner android avdmanager list device` or `mobile-runner android sdkmanager --list`. These commands run independently of Studio's session locks. When multiple devices are connected, specify the exact serial with `adb -s SERIAL`.

## Pick an Android release

Studio's **New Android emulator** form (**New device → Android → Create a virtual device**) and `create_android_avd` distinguish major releases, quarterly updates and explicit previews. Use `device_catalog` to see the variants and installed packages for your CPU. Availability depends on the local SDK. [Android 17 QPR2](https://developer.android.com/about/versions/17/qpr2/get) uses a separate package from the original 17 image. The [Android 18 Beta 1](https://developer.android.com/blog/posts/the-first-beta-of-android-18) profile requires explicit selection and may report an earlier base API at runtime. Use the image version to identify the build.

| Android | Tool arguments | Google APIs package on x86-64 |
|---|---|---|
| 18 Beta 1 | `"api":38,"preview":"beta1"` | `system-images;android-38.0-beta1;google_apis_ps16k;x86_64` |
| 17 QPR2 | `"api":37,"api_minor":2` | `system-images;android-37.2;google_apis_ps16k;x86_64` |
| 17 QPR1 | `"api":37,"api_minor":1` | `system-images;android-37.1;google_apis_ps16k;x86_64` |
| 17 | `"api":37` | `system-images;android-37.0;google_apis;x86_64` |
| 16, API 36.1 | `"api":36,"api_minor":1` | `system-images;android-36.1;google_apis;x86_64` |
| 16, API 36 | `"api":36` | `system-images;android-36;google_apis;x86_64` |
| 15 | `"api":35` | `system-images;android-35;google_apis;x86_64` |

Use a new AVD name to keep your current profile. For example, pass `{"name":"MobileRunner17QPR2","device":"pixel","api":37,"api_minor":2,"variant":"google_apis_ps16k","download":true}` to `create_android_avd`. The `_ps16k` images use 16 KiB memory pages. The download needs an existing SDK license acceptance. For interactive setup, set `MOBILE_AVD` and `MOBILE_ANDROID_IMAGE` to the new name and full package ID before running `mobile-runner setup android`. On Apple Silicon select `arm64-v8a` instead of `x86_64`.

The [emulator requires at least 4 GiB](https://developer.android.com/studio/releases/emulator#37-1-11) per Android 17 phone. The runner raises the guest RAM setting to that minimum for API 37 even if a smaller value is set for older profiles. Keep Android 15 as a lower-memory option.

Use SDK Command-line Tools 22.0 or later for decimal API levels. Version 12.0 can [produce an incorrect target](https://github.com/danny801208-beep/android-api37-emulator-ci-diagnostic). We reproduced the resulting SurfaceFlinger crashes on Windows with Android 17. On creation, Mobile Runner corrects the exact `target=android-0` placeholder using the selected SDK package and provisions 6 GiB of data space for modern templates. Existing profiles are left alone. If an old profile has this issue, create a new one with a different name.

On Windows, the runner uses ADB input and screenshots by default for new API 37 sessions. This avoids stale console frames observed with WHPX. Set `MOBILE_ANDROID_CONSOLE=1` before launch to try emulator console input and screenshots instead. The rendering GPU and the input transport can be selected independently.

On API 37 and newer emulators started by Mobile Runner, Android can report boot completion or an accessible button while a window is still appearing. The runner checks for a stable foreground window at startup and after launching an activity. ADB taps on these guests use one stationary 55 ms touch. On Windows the post-launch window check and 55 ms ADB tap also apply to API 35 and 36 emulators started with the optional instrumentation reader. Console input keeps its own timing. These checks are bounded so agents can still inspect permission dialogs. No tap is retried automatically. Use `wait_for` to verify the result in your app.

## Reuse a clean Android startup

For repeated tests, choose a dedicated, empty emulator profile. Set `MOBILE_ANDROID_QUICKBOOT=1` before starting Mobile Runner. Use `start_android` with `read_only: false` once, wait for the home screen and call `stop` to save a [Quick Boot snapshot](https://developer.android.com/studio/run/emulator-snapshots). This updates the AVD's persistent state. Avoid personal accounts or secrets. Use the same RAM, display, graphics and CPU settings on subsequent launches, with `read_only: true` so workers discard their changes. Omit the environment variable for normal cold boots.

On API 37 and newer read-only workers, the runner compares guest uptime with time spent starting this emulator. If the guest predates the launch by at least 30 seconds, it can recognize an already focused, fully awake home screen over its own wallpaper. Cold boots, missing uptime, unrelated overlays and app launches retain the stricter window checks. A failed restore can fall back to a normal cold boot.

## Browse the web on a test emulator

[Runner Browser](../android-browser/) opens Google in the device's Android WebView with a dark toolbar. It uses the WebView installed in the emulator image. The APK requests only internet access and does not change the default browser. Use it for public test pages on disposable devices. Avoid signing in or entering private information.

Build it offline with JDK 17, Android platform 35 and Build Tools 35.0.1. From the repository root, run `& .\android-browser\build.ps1` in PowerShell or `bash android-browser/build.sh` in Bash. Override `COMPILE_SDK` and `BUILD_TOOLS` to select other installed versions. Each build uses a fresh test key.

Drag `artifacts/mobile-runner-browser.apk` onto the Android device in Studio. Launch `org.mobilerunner.browser` from the device's **More** menu. An agent can also call `install` with the APK path and then `launch` with that package ID.

Tap the address field to edit the full URL. It accepts HTTPS addresses, bare host names and Google search terms. **Home** opens Google. **Full screen** hides the toolbar while keeping the Android system controls available. **Back** restores the toolbar, then navigates through page history. Changing sites restores the toolbar automatically.

## Speed up UI reads on disposable Android emulators

By default the runner uses the stock `uiautomator dump` command. For repeated tests, build the small [instrumentation APK](../android-ui/Reader.java) once. A JDK 17, Android platform 35 and Build Tools 35.0.1 are sufficient. Set the environment variable **before** launching Studio, the CLI or the MCP server.

Windows PowerShell

```powershell
& .\android-ui\build.ps1
$env:MOBILE_ANDROID_UI_APK = (Resolve-Path artifacts/mobile-runner-ui.apk).Path
```

Linux and macOS

```bash
bash android-ui/build.sh
export MOBILE_ANDROID_UI_APK="$PWD/artifacts/mobile-runner-ui.apk"
```

Use `start_pair` (disposable by default) or `start_android` with `"read_only":true`. Look for `"ui_reader":"instrumentation"` in the Android device info. The optional `ui_reader_startup` records `elapsed_ms` and `socket_probes` for the latest successful reader launch. `status_wake` indicates that shell output advanced a scheduled probe. These metrics exclude APK delivery and earlier failed launches. The runner installs this APK only in its own temporary AVDs with local ADB, on API 26 or newer. It ignores the setting on persistent and attached devices. Use a clean test AVD and only an APK you trust. The reader can see UI content across apps. Avoid running another UI automation service on the same guest.

The APK stays in the disposable guest until shutdown. Each build uses a fresh test signing key. If startup fails, check the guest and the reader build. An early instrumentation exit means the reader stopped before accepting a connection, even if the shell status was zero. A socket timeout means the reader did not become available in time. Current readers send a status when they start listening. This wakes one socket probe. The host still checks the reader protocol. Older APKs work without that signal. A rejected connection backs off to two seconds while the host watches the existing shell for an early exit. A transient instrumentation exit can trigger a fresh launch, up to three launches within the same deadline. A lost acknowledgement after a tap never triggers a second tap. Unset the variable or set it to `0` to return to stock UI reads on the next launch. See [measurements and limitations](../PERFORMANCE.md).

## Exercise three public Android applications

The [optional Android scenario](../examples/real-android-apps.json) runs on a clean English-language Android 15 `MobileRunner` AVD in read-only mode. The [download helper](../tests/fetch_public_apks.py) verifies pinned SHA-256 digests and caches about 128 MB in `artifacts/apks`. Review the releases before running third-party code. The repository does not redistribute their APKs.

```bash
python3 tests/fetch_public_apks.py
target/release/mobile-runner run examples/real-android-apps.json artifacts/public-apps
```

The test checks the result of 12 × 7 in [Fossify Calculator 1.4.0](https://github.com/FossifyOrg/Calculator/releases/tag/1.4.0), creates a note in [Fossify Notes 1.7.0](https://github.com/FossifyOrg/Notes/releases/tag/1.7.0), creates a deck in [AnkiDroid 2.25.3](https://github.com/ankidroid/Anki-Android/releases/tag/v2.25.3) and checks the note again after switching apps. It uses the Play variant of AnkiDroid to avoid requesting all-files access. No account or general storage permission is needed. The runner records four screenshots and returns a compact UI snapshot at every checkpoint.

For automated checks of the snapshots and PNGs, use Python 3.10+ with Pillow and the downloaded fixtures. Choose a fresh results directory and a clean, English, light-theme portrait Pixel AVD. The helper verifies the APK hashes again and never downloads files. It writes the exact scenario, a JSONL timeline and four PNGs. Its toolbar color checks are specific to these app versions and screen settings.

```bash
python3 tests/public_apps.py --runner target/release/mobile-runner --avd MobileRunner --out artifacts/checked-apps
python3 tests/public_apps.py --check --out artifacts/checked-apps
```

In the Windows ZIP, use `python` and `--runner .\mobile-runner.exe`. The second command rechecks the saved run without launching a device.

## Using x86Sim

Install the [x86Sim 0.23.0](https://github.com/x86sim/x86sim/releases/tag/v0.23.0) engine on Linux x86-64 or in WSL2. Run as a regular Linux user with Bash, glibc 2.39+, libstdc++6, GNU coreutils, findutils, ldd, flock and curl. Allow about 2 GiB for the tools and caches. Runtimes and SDKs are separate downloads. Setup installs only the engine. Check the [Apple software terms](../README.md#what-runs-where) that apply to you before downloading runtimes or SDKs.

```powershell
# Optional on Windows. The default WSL2 distribution is used if omitted.
$env:MOBILE_X86SIM_DISTRO = 'MobileRunner'
mobile-runner setup x86sim
mobile-runner check-x86sim
mobile-runner list-x86sim
mobile-runner studio
```

Running `setup x86sim` selects the official release in the current runner home. If you already use a tuned fork, keep its launcher path handy or try the release with a separate runner home and isolated x86Sim data and cache directories. The first boot after an engine update can rebuild translated system code. If you turned automatic cache updates off, [rebuild the shared image yourself](../setup/x86sim/README.md#rebuild-the-image-after-an-engine-upgrade) before starting a group. [Upstream installation changes](https://github.com/x86sim/x86sim/releases/tag/v0.20.0) keep ordinary app installs separate from that system image. Apps and their writable data still belong to each profile.

Setup verifies the pinned SHA-256, extracts the AppImage under the Linux user's home without FUSE, verifies the extracted files and records the executable and distribution in `x86sim.json` in the runner home. For offline installation pass a local release AppImage after `setup x86sim`. To register a trusted existing Linux launcher, run `mobile-runner setup x86sim --use /absolute/path/to/x86sim`. This checks the file and execute permission only. The same option works for `setup isim`. Explicit `MOBILE_X86SIM_BIN` and `MOBILE_X86SIM_DISTRO` settings take precedence for sessions. On Linux an executable on PATH is also supported.

Before boot, open **Setup**, expand **More checks** on the **Apple simulators** (x86Sim) row and click **Inspect an iOS build** (also **Inspect an iOS build…** in the command palette), run `mobile-runner inspect-x86sim "Build.ipa"`, or call MCP `inspect_x86sim` with a local `path`. The real [x86Sim archive reader](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/USAGE.md) checks a trusted build without starting an iPhone. Use `target_platform` for the detected platform of the binaries (the OS prefix `ios`, `tvos`, `watchos` or `visionos` with `_simulator` or `_device`, or `mixed_or_other`), and `format` for the local container. The upstream `kind` can say `ipa` even for a simulator ZIP with a Payload directory. Each row lists the platform, encryption status and any extra architecture slices. A successful inspection only establishes that x86Sim could parse the metadata. It cannot verify signing, installation, launch or behavior on iOS. An archive may be unpacked in temporary storage. Install Info-ZIP `unzip`, `tar` and `gzip` in Linux or in the selected WSL distribution. Keep the extraction directory on the Linux filesystem for lower latency when reading Windows builds.

Supported local inputs for inspection and installation are an `.app` or `.xcarchive` directory, an `.ipa`, or a `.zip`, `.tar`, `.tar.gz` or `.tgz` containing a single compatible app. Mobile Runner accepts local paths only. The optional command `python3 -I -B tests/inspect_x86sim.py --runner /path/to/mobile-runner` exercises all seven containers, device and simulator builds for all four platforms, a universal simulator ZIP and two expected errors using synthetic metadata, with no Apple software.

If an app appears in a screenshot but its controls are missing from
`snapshot`, check the launcher's boot log for a runtime layout warning.
When using a custom mount, keep the resolved runtime root under
`<name>.simruntime/Contents/Resources/RuntimeRoot`. Mounting directly on
a loose `RuntimeRoot` can prevent x86Sim from creating the bundle layout
that [accessibility and WebKit need](https://github.com/x86sim/x86sim/blob/v0.23.0/tools/launcher/core/src/mksimdevice.rs#L534-L555).
Stop all devices using the mount before changing it. Then start the
device and verify a known visible control with `wait_for`.

### Draw on the GPU

A GPU built into the processor can be enough for x86Sim. It picks a dedicated GPU if it can use one, then a built-in one, then the CPU. The **GPU for phones** row of `mobile-runner check-x86sim` shows the choice. If it names the CPU, run this command.

```sh
mobile-runner setup x86sim --gpu
```

- **On Windows**, WSL 2 shares every GPU through Direct3D 12, but Linux distributions leave out the Vulkan driver for it. The command builds [the version x86Sim maintains](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/USAGE.md#windows-wsl-2) from pinned source code and keeps it in your Linux home. That takes a 60 MB download, 500 MB of temporary disk space and one to three minutes. If build tools are missing, it first prints the `apt-get` command that installs them. x86Sim then runs its own drawing test on your GPU. Mobile Runner uses the driver only if that test passes, and keeps it when you update x86Sim. `mobile-runner setup x86sim --no-gpu` stops using it. The GPU and its Windows driver need Direct3D 12 Shader Model 6.6, 64-bit integers and native 16-bit types in shaders. If the command says that your GPU cannot be used, first update its driver in Windows. That does not help for an old GPU, whose phones stay on the CPU.
- **On Linux**, your distribution provides the driver. The command tells you what is missing, for example the `mesa-vulkan-drivers` package or access to `/dev/dri`. For an AMD GPU, also read the **GPU buffers (AMD)** row of `check-x86sim`.

Afterwards, stop all phones, restart Studio, then start the phones again. Phones on one GPU share the process that draws, and it keeps its driver until the last of them stops. If the x86Sim hub is running, stop it with `mobile-runner x86sim serve stop` so that it picks up the driver too. The first boot on a new driver took about two minutes on x86Sim’s test laptop, so start one phone before you start a group. To choose for one device, open it under **Controls**, expand **GPU** and set **Renderer**. With **CPU**, it stays on the CPU until you choose **Automatic**.

If the CPU has to draw, two settings reduce the work.

- **Detail → Reduced**, below **Renderer**, draws an iPhone with a 3x screen at 2x, without blur and with less motion. That took [a third of the CPU time](../PERFORMANCE.md#drawing-without-a-dedicated-gpu) in our test. The size changes at the next boot. Screenshots keep their size but look slightly different, so keep full detail for visual comparisons. In a terminal, use `mobile-runner x86sim --phone NAME fidelity fast`.
- `SIMFB_HZ=30`, set before you start Studio, lets phones draw at most 30 images per second instead of 60. It applies to every phone that starts afterwards.

x86Sim’s authors expect [about five minutes](https://github.com/x86sim/x86sim/blob/v0.23.0/tools/launcher/core/src/bootwatch.rs#L5) for a first boot that the CPU draws. A small laptop can need longer. Mobile Runner waits up to 15 minutes. It stops earlier if x86Sim reports that the boot makes no progress, or when you press Ctrl-C. To change the limit, set `MOBILE_X86SIM_BOOT_TIMEOUT_SECS`, up to 1800.

### Use the optimized x86Sim fork

Mobile Runner recognizes the [mobile-runner branch of the x86Sim fork](https://github.com/nassim-arifette/x86sim/tree/mobile-runner). It negotiates direct label taps, faster waits and lightweight status checks with the launcher. Stock x86Sim continues to use its supported commands. Watch, TV and Vision sessions use the standard snapshot path when the iOS shortcut is unavailable.

If you already built the fork, register its Linux executable or AppRun and enable its memory profile with the following command. The path is a Linux path on both Linux and Windows with WSL2.

```sh
mobile-runner setup x86sim --use /absolute/path/to/AppRun --optimized
mobile-runner check-x86sim
```

The setting passes `X86SIM_MOBILE_RUNNER=1` to the selected launcher. The profile can change display scale, cache behavior and background services. Use a test device and check the [fork's profile settings](https://github.com/nassim-arifette/x86sim/blob/f5ef0bf335da260430e3d0ede79c392f52883949/MOBILE-RUNNER.md) before measuring performance. Run the same setup command without `--optimized` to clear the saved setting. Set `X86SIM_MOBILE_RUNNER=0` to disable it for one process. Restart Studio after changing the launcher. The standard installer still installs the official release. See the [benchmark and memory guide](../setup/x86sim/README.md) for controlled comparisons.

The official 0.21.0, 0.22.0, 0.22.1 and 0.23.0 launchers and the optimized M2 launcher can each serve several live sessions through one MCP process. Only sessions using the same launch command, distribution and memory settings can share it. The last session releases the process. This reduces the number of launcher processes and does not merge device settings, installations or user data. An unexpected process exit affects every session on that connection. Set `MOBILE_X86SIM_SHARED_MCP=0` before starting Mobile Runner for separate processes. Other launchers use separate processes. See the [launcher memory measurements](../PERFORMANCE.md#sharing-the-official-0210-launcher).

On x86Sim 0.22.0, 0.22.1 or 0.23.0, pausing a simulator for at least a minute can release RAM on hosts with compressed swap only. Resume can take longer. A separate systemd scope for each device keeps the rest of the group active. See [shared limits and pausing](../setup/x86sim/README.md#keep-one-phone-pausable-within-a-shared-budget).

x86Sim refuses a start when less than 3 GB of memory is available (`X86SIM_MIN_FREE_MEM`), when `X86SIM_MAX_DEVICES` phones already run, when the one-minute load reaches twice the number of CPUs (`X86SIM_MAX_LOAD`), or when the graphics helper shared by the phones on one GPU runs short of texture or sampler slots. A start from Mobile Runner only takes free room, so it never stops an open phone, not even one left untouched for a long time. Stop a device or free some memory, then start again. The x86Sim hub and other clients can still stop a phone once the client that started it has not used it for 30 minutes. To exempt it, run `mobile-runner x86sim limits keep ID` after each start, with the `id` that `mobile-runner list-x86sim` shows, for example `device-a64-qa-1`.

For a group of trusted local devices, select **Use less memory on new starts** to release large capture buffers and opt new launcher processes into Linux page merging where available. Captures can take longer. Turn it off for latency-sensitive previews. The setting leaves the host scanner unchanged. Set `X86SIM_KSM=0` to skip the runner's page merging request while keeping the buffer change. From 0.22.0, x86Sim itself opts every new phone in while the host scanner runs. Leave the scanner off to keep the pages of different phones apart.

Open **Performance** or measure a pinned group to check how many processes opted in and the size of their merged mappings. KSM counts each mapping in full. Compare proportional memory (PSS) across the same group to assess the actual cost. Apps, accounts and changes to a device remain separate. Use the group installer to send one build only to selected devices.

### Experimental firmware devices

In **Apple simulators → Devices**, expand **Firmware devices** to load the separate firmware catalog. The official 0.22.0, 0.22.1 and 0.23.0 builds offer iPhone 14, iPad mini, Apple Watch Series 9, Apple TV 4K, Apple HomeView and MacBook Air M1. Use the regular simulator catalog for Vision Pro. Existing devices remain under **Saved devices**.

Choose a model to see the build, download size and prepared size. **Download firmware** asks for confirmation before contacting Apple. Leave room for both the download and the prepared system. For example, the iPhone 14 image requires about 33 GB during preparation. Choose **Create firmware device** only once preparation succeeds. Creating a profile leaves it off. Use **Start in Studio** for an individual device.

[Upstream documents the limitations](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/RETAIL.md). Some actions are unavailable. [First boot on iPhone and iPad can require 16–19 GB of RAM](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/RETAIL.md). Check the memory available inside Linux or WSL first. Use simulator profiles for device groups. The offline capacity planner assumes simulator profiles and checks the actual device kind under lock at launch.

Use `mobile-runner list-x86sim --live` to check power state, pairing and clone support before a group start. To compare the prepared code for specific profiles, repeat `--cache-for` with their exact names.

```sh
mobile-runner list-x86sim --live --cache-for "QA 1" --cache-for "QA 2"
```

The [code groups](MCP-IMPROVEMENTS.md) describe reusable translations. Measure a running group to check how many pages it actually shares. For a [custom cache](../setup/x86sim/README.md#checking-a-custom-translation-cache), use the same launcher and configuration as the group.

Use `mobile-runner list-x86sim --firmware` for the offered firmware IDs and sizes. Ordinary device discovery skips this disk scan. The [MCP examples](MCP-IMPROVEMENTS.md#experimental-firmware) cover discovery and creation.

### Create and run an Apple simulator

Already have a saved simulator? Under **Ready to start**, look for **Apple simulator · x86Sim** and choose **Start**. The screen opens on the Studio grid. A row labeled **iPhone VM · vphone** starts a different engine.

![Studio shortcut for a saved iPhone 17 Pro. The row reads Apple simulator · x86Sim (WSL 2) and has a Start button.](../assets/screenshots/studio-x86sim-start.png)

1. On **Start a device**, choose **Apple simulators · x86Sim**. This opens the **Devices** panel in Studio. You can also open **Apple simulators** in the sidebar, including while another device is running. Studio reads the x86Sim catalog on request, so opening the home screen does not start WSL. Choose **Refresh** to scan again. **Check x86Sim requirements** reports graphics, missing runtimes, memory and other limits. For agents, `check_x86sim` can succeed with `ready: false`. Read the individual checks.
2. In **Devices**, choose a family and model. The configured engine supplies the list, resolution and scale. The standard 0.22.0, 0.22.1 and 0.23.0 catalogs have 85 variants across iPhone, iPad, Apple Watch, Apple TV and Apple Vision Pro. The compatible OS family is iOS, watchOS, tvOS or visionOS. A listed model still needs a compatible runtime.
3. Choose **Get runtimes** or **Versions**. Select a platform and build. Review the download size and confirm **Download** to fetch that build from Apple. Downloads can take several gigabytes and need additional space for extraction. Use **Manage versions** to follow native progress, manage caches or delete a runtime.
4. Choose **Back to devices**, leave the runtime on **Automatic** or select an installed build, then enter a unique name and choose **Create device**. Choose **Start in Studio** under **Saved devices** to put its screen on the grid. **Open in hub ↗** opens a separate tab for the native interface. Studio remembers the name of the last simulator you created or started and offers **Start** on the home screen alongside Android and vphone. If a simulator was removed outside Studio, refresh the panel to update the shortcut. A device with a missing runtime stays visible in the panel.
5. For Android alongside a simulator, choose **New device → Android + iPhone → Apple simulator · x86Sim**. Use **Find x86Sim devices** or **Browse models and runtimes**. The second option returns a chosen device to the start form. Existing scenarios still use the key `ios.x86sim` for all five families.

### Inspect, control and pair devices

Open the wrench on a running card or select a device under **Controls**. While visible, the panel samples memory, CPU, uptime, processes and GPU information. Missing counters appear as a dash. Hardware controls follow the model. Use the wheel for the Digital Crown, arrow keys and Enter for Apple TV, and click or drag for Vision Pro gaze and pinch. The iPhone Duo has hinge presets.

| Section | What to use it for |
| --- | --- |
| Inspect | App logs, network capture and mocks, accessibility inspection and audits, web content, profiling and processes |
| Device | Feature presets and toggles, GPU and drawing detail, simulated conditions, resource limits, apps, saved states, lifecycle and pairing |
| This browser | Sharing, recording, sound, streaming, keyboard and pointer controls |

In **Pair**, choose an iPhone and an Apple Watch. **Pair devices** applies the pairing on their next boot and starts them together. **Show both in Studio** opens the two Studio sessions in order. The other pairing actions can list, activate, reconfigure or remove pairs. Some changes restart running devices. Use an unpaired device for independent tests.

**Full screen and tools** opens the selected device in the official local hub, which requires its own tab. Use it for live audio and stream quality, interactive Web Inspector, the 3D view, device sharing and full browser input. Studio does not see what you do there, so turn on **Keep awake** in the card’s **More actions** menu first. Before opening a device page, Studio checks its folder and name against the current list. If the device changed, refresh **Devices**. Avoid giving a profile the same name as another profile’s folder. Older hubs can show the wrong header in this case.

**Open hub** starts or reuses the local server on `127.0.0.1:7380`. It never starts a tunnel. Keep the hub's control URL private. The hub and Studio have independent session lifetimes. To stop the hub explicitly, run `mobile-runner x86sim serve stop`.

### Managed and native automation

Use `list_x86sim` to read `models`, `specs`, `runtimes` and saved devices in the backward-compatible `phones` field. The managed `create_x86sim` tool accepts `model`, `name` and an optional `runtime` build or version. These example steps assume a compatible watchOS runtime is installed.

```json
[
  {"name":"create_x86sim","arguments":{"model":"Apple Watch Ultra 3 (49mm)","name":"QA Watch"}},
  {"name":"start_ios","arguments":{"x86sim":"QA Watch","target":"watch"}},
  {"name":"x86sim_action","arguments":{"target":"watch","tool":"sim_crown","arguments":{"delta":120,"steps":1}}},
  {"name":"stop","arguments":{"target":"watch"}}
]
```

With a managed target, use `x86sim_action` with `tool: "list"` to see the available session operations. Studio binds the device name. Omit `phone` from the nested arguments. Use `pause_device` and `resume_device` for managed pause state.

**All tools** lists the engine's full native MCP catalog, including extensions. Search by name or description, use the generated fields or **Edit JSON**, then choose **Run**. Native tools use Linux paths even on Windows. The panel keeps one native connection for operations that share state, such as profiling. If the device sleeps because it was idle, the tool wakes it and keeps it awake until it ends. **Copy MCP configuration** adds a separate native server to an agent configuration. This mode has the full privileges of the installed engine. Studio's target locks, agent holds and activity feed apply only to managed calls. Avoid simultaneous commands from the hub, a native client and a managed session on the same device.

The local CLI forwards the command and its arguments directly to the configured Linux executable, including inside the selected WSL distribution. It preserves the native streams and exit status. Use this path for interactive prompts, long-running operations, large payloads and commands without an MCP equivalent.

```sh
mobile-runner x86sim help
mobile-runner x86sim device models
mobile-runner x86sim runtime list all --json
mobile-runner x86sim mcp
```

Set `MOBILE_X86SIM_PHONE` for a default phone. Explicit vphone or Xcode selectors take precedence over this default. Rescanning in Studio never starts WSL automatically. A session keeps one local MCP child open. It starts a stopped phone and stops it on close. A phone already running stays up. The runner checks for a working input service when the engine reports its status. A locked phone needs your attention in x86Sim before launch. Windows drive paths are translated with wslpath. Screenshots use x86Sim's default one pixel per point. For `wait_for` the adapter checks exact visible labels or identifiers in accessibility snapshots. This avoids substring matches such as “Not Saved” when testing for “Saved”. A cold app launch can take up to 300 seconds before a transport timeout. Never reissue a launch on a lost reply without checking the guest first.

## Use an existing vphone-linux engine

Use the directory containing `run-vphone.sh` and `qemu/build/qemu-system-aarch64`. It can be a checkout or an extracted build. Keep the engine separate from the VM directory containing `Disk.img`. Use a trusted build because setup runs QEMU to inspect its capabilities.

```bash
mobile-runner setup ios --use "/opt/vphone-linux"
mobile-runner check-vphone "/path/to/prepared/phone"
```

Registration works offline. Mobile Runner writes a managed launcher under its own home, keeps the original engine files in place and discovers phones under the engine's `vms` directory. Rerun the same `--use` command after an engine update. For a source checkout, install the [upstream dependencies](https://github.com/YahiaAngelo/vphone-linux/blob/main/docs/SETUP.md#2-install-the-dependencies) and run [`./build.sh`](https://github.com/YahiaAngelo/vphone-linux/blob/main/build.sh) there to build the emulator and graphics libraries. Image preparation is separate.

Setup checks the `vresearch101` machine, the requested accelerator, the `apple-gfx-mmio` properties and a guest control device. An x86-64 Linux host uses TCG for this ARM guest. KVM accelerates the separate x86 Android emulator. A successful capability check cannot establish Vulkan compatibility, guest readiness or permission to use a given image.

For an optional check with a real QEMU and no firmware image, run the following command on Linux. It uses a temporary runner home, instantiates the guest control device, attaches over a private QMP socket, verifies a VGA capture and detaches. This uses a generic ARM machine held before execution. It does not test iOS, the guest daemon or Metal rendering. Use the [paired counter](#run-the-same-test-on-android-and-iphone) for those guest checks when an authorized template is available.

```bash
python3 -B tests/linux_vphone_engine.py ./mobile-runner "/opt/vphone-linux"
```

## Sharing a vphone template on Windows or Linux

For an initial build on one drive, [vphone-windows 0.5.34](https://github.com/atomsprout/vphone-windows/blob/v0.5.34/app/vphone-make.ps1) checks for 80 GiB of free space for its new WSL distribution and 70 GiB for the Windows phone folder. Some of these files remain after setup. Once you have a working template, simultaneous test sessions can share it. Each uses extra space for private state and the blocks it writes. Leave room on the Windows temporary drive for those writes.

The experimental **Start a temporary iPhone VM copy** option is available on Windows and Linux when you start an iPhone VM from a folder (**New device → iPhone → More ways to start → Start an iPhone VM from a folder**) or pair it with Android in the **Android + iPhone** tab. Run `mobile-runner setup ios` after updating the runner to regenerate its managed launcher. Start with a trusted, fully prepared, powered-off raw vphone folder. Close the standalone app first. Do not update, restore, move or export the template during tests.

Linux discovery includes [vphone's device library](https://github.com/YahiaAngelo/vphone-linux/blob/main/setup/lib/common.sh)
at `~/vphone-setup-work/devices`. Set `VSETUP_DEVICES` to replace this location,
or `MOBILE_VPHONE_VMS` to add search directories. Use `mobile-runner check-vphone`
to check the files and shared memory available to the current user.

Linux copies require `qemu-img` (Debian package `qemu-utils`), a vphone QEMU
build and the protected overlay layout in the [upstream launcher](https://github.com/YahiaAngelo/vphone-linux/blob/main/run-vphone.sh).
Repeat the original setup command (including `--use` for external engines) to refresh the managed launcher. When starting a
temporary copy, the runner checks the installed QEMU devices and prefers
`virtio-vsock-uds-pci` with a private Unix socket. A build with only
`vhost-vsock-pci` needs read/write access to `/dev/vhost-vsock` and Linux 5.3+
with `pidfd_open`. In this mode, the runner binds its guest connection to the
launched process and rejects further calls after that process exits. It
reports the endpoint as `vsock:CID`. The two transports never switch mid-session.

On hosts with 4 KiB pages, reserve space in `/dev/shm` for each iPhone's RAM
(4 GiB by default). Check free space in `/tmp` for each VM's changes. On a
tmpfs those writes consume memory. Each session has a private QCOW2 overlay,
independent boot state and a private QMP socket. The shared disk lock protects
against concurrent writers using the managed launcher. Tests on Linux use
real overlays, synthetic disks and simulated QMP. The Unix connection test
uses a simulated guest service. The kernel transport test verifies selection
and process ownership without sending data to a live guest. These checks do
not demonstrate an iOS boot. The Windows counter test has also run against
a prepared iOS guest.

Each of these MCP calls uses `boot_vphone` with its own target. They can share one base. Use the same `path` and `disposable` fields inside `ios` with `start_pair`.

```json
{"target":"ios-a","path":"C:/QA/phone","disposable":true}
```

```json
{"target":"ios-b","path":"C:/QA/phone","disposable":true}
```

Wait for both targets to be ready before using `run_matrix`. Reserve separate memory and CPU capacity for each running emulator. The target count is a software limit, not a hardware capacity estimate. Both instances start with the template's model, OS, identity and accounts. Use a clean test template. Preparing another iPhone model or another iOS release requires its own compatible base.

Mobile Runner opens `Disk.img` read-only, copies the boot configuration and auxiliary state into per-instance temporary folders and uses a QEMU temporary overlay for guest writes. The base must remain available until every copy stops. An existing `Disk.qcow2` or an incompatible launcher makes temporary startup fail explicitly. Call `stop` with the target name to shut down that copy and discard its changes. In Studio, the card's stop action for such a copy is **Stop and discard copy**. Closing the runner also ends its temporary instances. A crash may leave temporary files behind. Persistent vphone sessions still detach on `stop`. The separate `clone_vphone` action still makes a full, independent copy on Windows.

## Checking vphone before startup

In Studio, open **Setup**, click **Open guide** on the **iPhone VM** (vphone) row, then click **Check iPhone VM files**. The same button checks the selected VM in the **Android + iPhone** tab of **New device**, and the folder you enter under **More ways to start → Start an iPhone VM from a folder**. The CLI command `mobile-runner check-vphone` and the MCP tool `check_vphone` report the same file checks. For an incomplete or unlisted copy, run `mobile-runner check-vphone "path/to/VM"` or supply the MCP `path` field. Inspect `ready`, individual `checks` and `phones` even if the command exits successfully. A diagnostic with `ready: false` indicates a missing or unverified requirement.

The file check reads launcher and bundle metadata, including the disk, NVRAM, ECID and boot files referenced in XML configuration. It does not execute the launcher or create a VM. A custom launcher's dependencies require separate verification. A binary property list on Linux requires separate verification as well. A passing result says nothing about graphics, firmware rights, active locks or whether iOS actually boots. Use `wait_ready` after starting the VM.

On Linux, check `shared_memory_sufficient` separately from file readiness. A value of `false` means the standard launcher's current `/dev/shm` space falls short for one guest. The corresponding check gives the available and required bytes. A value of `true` confirms only the mount capacity at that moment. A value of `null` means this check did not apply or could not determine the size. It does not estimate available physical RAM.

## MCP device control

Start with `sessions` and `{"capabilities":true}`. Keep the returned numeric `session` with its `target` to prevent queued commands from reaching a replacement device. Refresh both after reconnecting to Studio. The [MCP examples](MCP-IMPROVEMENTS.md#using-the-managed-server) cover selectors, bounded scrolling, confirming a tap, validating a matrix and handling interrupted calls.

## Commands

- `mobile-runner studio` — opens Studio in your browser: Grid, Compact and Focus layouts, device frames, hardware keys, drag-and-drop `.apk`/`.ipa` install, the New device sheet, the Setup checklist, the Test panel and the agent Activity feed. Add `--no-browser` to print or save the link without opening a browser.
- `mobile-runner mcp` — starts the stdio JSON-RPC MCP server (or `mcp --join` to share live Studio instances with your AI agent, or `mcp --studio` to also serve a Studio for the MCP server's own devices).
- `mobile-runner setup android` — installs the Android SDK and creates the `MobileRunner` AVD.
- `mobile-runner setup isim` and `mobile-runner setup x86sim` — install a Linux engine or register one with `--use`. `mobile-runner setup x86sim --gpu` lets its phones [draw on the GPU](#draw-on-the-gpu).
- `mobile-runner build-ios` — compile a trusted project with the chosen local toolchain.
- `mobile-runner setup ios` — checks platform prerequisites and configures the installed iOS engine. On Linux, use `setup ios --use ENGINE_DIR` to register a trusted local build.
- `mobile-runner doctor` — discovers Android AVDs, ADB devices, vphone launcher, local iOS VMs (`Disk.img`), and Appium.
- `mobile-runner check-vphone`, `check-x86sim`, `list-x86sim` and `inspect-x86sim` — run the read-only checks described in [Checking vphone before startup](#checking-vphone-before-startup) and [Using x86Sim](#using-x86sim).
- `mobile-runner tools` — lists every MCP tool with its arguments.
- `mobile-runner run examples/android-settings.json` — executes a JSON scenario from the CLI. Use `run --join` to run it on the sessions of a running Studio.

## Run several phones on one PC

Start one `mobile-runner studio`, then click **Connect an AI agent** and add the configuration it copies to each agent. This connects the agents to the same fleet with `mcp --join`. Treat the local URL as a secret. The clients share access to all sessions, so give each agent a distinct target.

For two copies of a prepared Android AVD, call `start_android` with these arguments in separate requests.

```json
{"target":"phone-a","avd":"MobileRunner","read_only":true}
```

```json
{"target":"phone-b","avd":"MobileRunner","read_only":true}
```

Send each action with its target. A single MCP connection runs independent devices concurrently and preserves order on a target. Match responses by JSON-RPC ID. Use `run_matrix` for the same ordered scenario on up to 64 active targets, with at most eight running steps in parallel. When restricting steps with `only`, give every target at least one step. The runner rejects uncovered targets before acting on any device. Check the returned `ok` and individual results even when the MCP request succeeds. Use `stop` to release each Android emulator started by the runner.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/screenshots/studio-take-over-dark.png">
  <img src="../assets/screenshots/studio-take-over-light.png" alt="A Studio device card under manual control after Take over, with Hand back" width="100%">
</picture>

Studio shows what the connected agents do. While an agent calls a device, the card names the agent and the call. The **Activity** tab of the **Connect an AI agent** panel lists the calls by device, newest first. Text typed into a device is not shown there. To use a device yourself, click **Take over** on the card or in its **More actions** menu. Calls to that device from connected agents and from `run --join` are then refused, except `screenshot`, `snapshot`, `source`, `logcat`, `device_logs` and `vphone_apps`. Other devices are not affected. Click **Hand back** when you are done. A hold ends after 30 minutes, and Studio renews it while you keep using the device. It also ends when the device's session ends or Studio restarts.

Start with two devices and measure before adding more. On a Windows PC with 16 GB of RAM, the counter test passed on **one iPhone and one Android 15** together. A separate run passed on **three Android 15 emulators**. Four Android guests booted, but the test could not verify all four apps. See [Windows memory measurements](../PERFORMANCE.md#windows-memory-usage-with-multiple-devices) before sizing a fleet.

## Resource Optimization (Eco Defaults)

- **Studio** refreshes screens automatically by default (**View → Screen refresh → Automatic**). Each tab shares eight automatic captures per second across visible cards. Captures slow down when frames repeat. When an agent's call on a device ends, its card goes first. In a grid, Studio releases the last automatic image after a card has been offscreen for five seconds and fetches a fresh one on return. Paused devices, manual refresh and explicit camera shots keep their image. Idle local emulators pause after 20 seconds and resume on interaction. Studio marks them **Sleeping**, and a device you pause yourself **Paused**. To keep one device running, check **Keep awake** in its **More actions** menu. For groups, **View → Screen refresh → Selected first** keeps the selected screen at its normal preview resolution. Other visible devices request previews up to 192 pixels wide every two seconds or slower. Input feedback can refresh them sooner. For devices that only provide full PNGs, Studio compares the encoded image first and scales changed frames in rows. Interlaced or animated PNGs stay at their original size. The selected device, MCP screenshots and touch coordinates keep their usual resolution. A fixed **Live** rate (1, 2 or 4 fps) keeps a single device awake. In a grid with several devices, the fixed rate applies to the focused card. A live group has its own setting, **When idle**. Set `MOBILE_IDLE_PAUSE_SECS=0` for long-running background tests. New groups then stay awake too, unless you choose a delay.
- **Android** defaults to two cores and 1024 MiB of guest RAM, with a 4096 MiB minimum for API 37 and newer. Snapshots, audio and virtual cameras are off by default. Set `MOBILE_ANDROID_RAM_MB` and `MOBILE_ANDROID_CORES` to adjust. The GPU defaults to `auto`. Set `MOBILE_ANDROID_GPU=host` before startup to request hardware rendering. Set `MOBILE_ANDROID_CONSOLE=0` to use ADB shell input and capture on local emulators. If graphics fail after changing apps, try a cold boot with `MOBILE_ANDROID_QUICKBOOT=0` and `MOBILE_ANDROID_GPU=swiftshader`. For apps that do not require Vulkan, `MOBILE_ANDROID_VULKAN=0` passes the [Android Emulator option](https://developer.android.com/studio/run/emulator-troubleshooting#cannot-create-snapshot) `-feature -Vulkan` and can be used with host OpenGL. Use a cold boot when changing Vulkan support. A Quick Boot state created with Vulkan may be rejected with Vulkan disabled. Leave the variable unset for normal SDK behavior.
- **iOS (vphone)** uses 4 GiB of guest RAM, two vCPUs, a 30 Hz display and the upstream translation cache size. Override with `MOBILE_VPHONE_MEM`, `MOBILE_VPHONE_SMP`, `MOBILE_VPHONE_TB_SIZE` (MiB) and `MOBILE_VPHONE_FPS`. On Windows, `MOBILE_VPHONE_SMP=auto` delegates CPU selection to the installed launcher. Shut down existing VMs and rerun `mobile-runner setup ios` on Linux or Windows to install the updated launchers and disk locks. Increasing the cache can reduce recompilation at the cost of host memory. The GPU handles graphics while QEMU translates ARM64 code on x64 CPUs.
- Guest RAM excludes the emulator, translation cache and graphics buffers. Pausing saves CPU and retains memory for a quick resume. On suitable Linux hosts, x86Sim can [compress the memory of a paused phone](../setup/x86sim/README.md#pause-the-idle-phones-of-a-group). Studio streams APK and IPA uploads up to 256 MiB to temporary storage.

## Local iOS Engine: Native Rust `vphone`

- **Screen & touch**: direct QMP control (`screendump`, `input-send-event`, `send-key`, `stop`/`cont`).
- **Native Rust `vphoned` client** ([`src/vphoned.rs`](../src/vphoned.rs)): supports Linux `AF_VSOCK`, hybrid Unix sockets, and Windows TCP bridges.
- **Native iOS actions**: streaming `.ipa` upload/install (`install`), launch by Bundle ID (`launch`), app listing (`vphone_apps`), unlock (`vphone_unlock`), hardware buttons (`press_key`: `home`, `lock`, `volume_up`, `volume_down`), and instant Btrfs CoW VM cloning (`clone_vphone`, or **New device → iPhone → Create a virtual device** in Studio).
- **Auto-discovery**: place iOS VM folders (containing `Disk.img`) in `<MOBILE_RUNNER_HOME>/vphone/vms/<name>/` or set `MOBILE_VPHONE_VMS`. Studio lists them in the sidebar under **Ready to start**.

### Optional attached phones

The automated checks for these connections simulate the ADB and Appium protocols. Validation on physical phones is pending.

- Android phones with [USB debugging enabled](https://developer.android.com/studio/run/device) and this computer authorized appear in the ADB list. In Studio they appear under **Connected devices** in the sidebar and in the **Android** and **Connect** tabs of **New device**. Start one there, use **Connect over USB or ADB** in either tab, or call `attach_android` with the exact `serial`. Stopping an attached session leaves the device running. Its card's stop action reads **Disconnect device**.
- For an iPhone, `connect_ios` uses the existing Appium server specified by `MOBILE_APPIUM_URL`, for example `http://127.0.0.1:4723`. In Studio, use **Connect an iPhone with Appium** in the **Connect** tab of **New device**. Local `start_ios` and `start_pair` ignore this URL. A Mac can use a [configured real-device XCUITest session](https://appium.github.io/appium-xcuitest-driver/latest/preparation/real-device-config/). On [Windows or Linux](https://appium.github.io/appium-xcuitest-driver/latest/guides/non-macos-hosts/), a compatible XCUITest driver needs iOS 18+, a prepared RemoteXPC tunnel and an explicit device ID. This integration uses an already signed and installed WebDriverAgent. Mobile Runner does not provision WDA, open a tunnel or accept device trust prompts. Check the exact WDA bundle identifier and suffix expected by your driver.

Example CLI scenario for an already prepared iPhone. Replace the sample values before use. The application bundle ID and the WDA bundle ID identify different apps.

```json
[
  {"name":"connect_ios","arguments":{"device":"iPhone","udid":"<device UDID>","platform_version":"18.5","preinstalled_wda_bundle_id":"org.example.WebDriverAgentRunner","bundle_id":"org.example.myapp"}},
  {"name":"snapshot"},
  {"name":"stop"}
]
```

## Build

Use a recent stable Rust (tested with Rust 1.100). The Windows GNU target also needs a MinGW linker. Its executable is in `target/x86_64-pc-windows-gnu/release`.

```bash
cargo build --release --locked
cargo build --release --locked --target x86_64-pc-windows-gnu
```

Studio's HTTP server is tiny_http 0.12.0 with local fixes for request limits and timeouts. `Cargo.toml` selects the copy in `third_party/tiny_http` with `[patch.crates-io]`, so `Cargo.lock` lists it without a registry checksum. [PATCHED.md](../third_party/tiny_http/PATCHED.md) lists every change.
