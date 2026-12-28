# Studio screenshots

[44 iPhones](#a-group-of-44-iphones) · [12 Android emulators](#install-one-apk-on-six-of-twelve-android-devices) · [36 devices](#a-mixed-group-of-36) · [Dark and light themes](#studio-in-dark-and-light-mode) · [Back to Mobile Runner](../../README.md)

Select any screenshot to open the full-size PNG.

## Starting an x86Sim device

[![An iPhone 17 Pro profile with a Start button in Studio on Windows.](studio-x86sim-start.png)](studio-x86sim-start.png)

[The Start row](studio-x86sim-start.png) shows an installed iPhone 17 Pro profile in Studio on Windows with WSL 2. We captured this shortcut before boot. The profile name includes the test engine version. See [how to start an Apple simulator](../../docs/GUIDE.md#create-and-run-an-apple-simulator).

## Live device group

[![Six iPhones and six Android emulators on their home screens in Studio.](studio-group-home.png)](studio-group-home.png)

The [dark](studio-group-dark.png) and [light](studio-group-light.png) views are browser screenshots from the same Studio session. We switched themes while all twelve devices were running. Each PNG captures the entire interface in one frame.

| Dark mode | Light mode |
| --- | --- |
| [![Twelve devices in dark mode. Both counters on the right show 3.](studio-group-dark.png)](studio-group-dark.png) | [![The same twelve devices in light mode, with both counters still at 3.](studio-group-light.png)](studio-group-light.png) |

- **Top row** — six iPhone 17 Pro simulators on iOS 27.2 using x86Sim 0.22.1.
- **Bottom row** — six temporary Pixel profiles on Android 15 using the Android Emulator with KVM. All six restored a Quick Boot state and reported the Tesla T4 as their OpenGL renderer.

We started the group with Mobile Runner `0dfb995` on a Linux host with eight vCPUs and 32,096 MiB of RAM. We gave the devices short names using Studio’s rename control. The final column shows the iOS and Android versions of our counter app. On each device we checked the value after each of three taps. All twelve sessions stayed active through both screenshots and closed after the check.

## A group of 44 iPhones

[![Studio shows all 44 iPhones and a separate memory reading for the shared GPU helper.](studio-group-44.png)](studio-group-44.png)

[Open the full 3600 × 2060 capture](studio-group-44.png) to see all 44 iPhone 17 Pro simulators in one window. We launched the same counter on ten devices, checked 19 taps, then read all ten values again. The other 34 stayed on the Home Screen. The dark wallpaper on most devices comes from the test profiles.

The Performance panel shows the selected iPhone’s share of host memory and a separate GPU helper shared by all 44 sessions. A group sample on this Linux host measured 16,378 MiB of proportional memory across the phones and 572 MiB for that helper, counted once. All 44 sessions remained active for over six minutes after startup. This measurement covers a light workload with x86Sim 0.22.1 and iOS 27.2 in density mode. Larger apps can use more memory.

## Install one APK on six of twelve Android devices

[![Six Android home screens above six copies of the counter with values from 1 to 6.](studio-group-android.png)](studio-group-android.png)

[Open the Android grid](studio-group-android.png) to see the result of sending one APK to Pixel 07 through Pixel 12 in Studio. The top row stayed on the launcher. We checked that none of those six devices had the app. Each phone in the bottom row kept its own counter, from 1 to 6.

Mobile Runner `06142f9` restored all twelve Android 15 emulators from one clean Quick Boot template on a Linux host with KVM and a Tesla T4. Each emulator had a private writable overlay. In a separate check on the same devices, we enabled the option to skip matching APKs and sent the same file again. All six matched and kept their counter values.

## A mixed group of 36

[![31 iPhones and five Android emulators in four rows. Both platforms appear in the last row.](studio-group-36.png)](studio-group-36.png)

[Open the 2660 × 1810 capture](studio-group-36.png) to see 31 iPhone 17 Pro simulators and five Android emulators running in Studio on one Linux host. The last row shows both platforms together.

All iPhones had the counter app installed. None of the Android devices had it. We sent the APK once to Pixel 04 and Pixel 05 and checked that Pixel 01 through Pixel 03 still had no counter. We verified 20 taps across the eight open counters and checked the values again after the capture. The [benchmark notes](../../PERFORMANCE.md#live-device-group-results) distinguish this session from the heavier input tests.

## Other screenshots and recordings

The [side-by-side view](studio-live-dark.png), [Performance panel](studio-performance-dark.png) and [video demo](../demo/mobile-runner-showcase.mp4) show an Android 15 emulator and an x86Sim iPhone running together on a Linux host. See the [recording notes](../../PERFORMANCE.md#live-studio-recordings) for details.

| Browsing side by side | Performance while browsing |
| --- | --- |
| [![NASA’s YouTube channel on the Pixel and iPhone.](studio-live-dark.png)](studio-live-dark.png) | [![CPU, memory and GPU helper readings for the iPhone while both browsers are open.](studio-performance-dark.png)](studio-performance-dark.png) |

With both phones on their home screens, the **Performance** panel shows the iPhone’s memory and the GPU helper on separate graphs.

[![An x86Sim iPhone and Android Pixel with CPU, memory and GPU helper graphs on the right.](studio-pair-performance.png)](studio-pair-performance.png)

### Studio in dark and light mode

The dark screenshots below and the [earlier guided demo](../demo/mobile-runner-introducing.mp4) use the Studio interface with a local demo backend. The phone screens show [NASA’s YouTube channel](https://www.youtube.com/@NASA) in mobile WebKit and Chromium viewports. The device sessions, agent actions and test results are staged.

| Dark mode | Light mode |
| --- | --- |
| **New device** [![Choose an Android and iPhone pair in the dark New device dialog.](studio-new-device-dark.png)](studio-new-device-dark.png) | **New device** [![Choose both devices in the light New device dialog.](studio-new-device-light.png)](studio-new-device-light.png) |
| **Side by side** [![Two phones display NASA’s channel in a demo session.](studio-side-by-side-dark.png)](studio-side-by-side-dark.png) | **Side by side** [![Two phones display Wikipedia in Chrome and Safari.](studio-side-by-side-light.png)](studio-side-by-side-light.png) |
| **Agent activity** [![The Activity panel lists agent actions beside both phones.](studio-agent-dark.png)](studio-agent-dark.png) | **Agent activity** [![Agent calls appear beside the Wikipedia pages.](studio-agent-light.png)](studio-agent-light.png) |
| **Take over** [![Manual control blocks an agent’s tap on the Pixel.](studio-take-over-dark.png)](studio-take-over-dark.png) | **Take over** [![A Hand back button appears above the phone under manual control.](studio-take-over-light.png)](studio-take-over-light.png) |
| **Run a test** [![The Test panel shows four steps passing on both devices.](studio-test-dark.png)](studio-test-dark.png) | **Run a test** [![The Test panel lists the steps for each phone.](studio-test-light.png)](studio-test-light.png) |

The earlier light screenshots show Wikipedia in Chrome on an Android emulator and Safari on an iPhone engine. Wikipedia content © [Wikipedia contributors](https://en.wikipedia.org/wiki/Smartphone), licensed under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). Wikipedia is a trademark of the Wikimedia Foundation.

Android, Chrome, Pixel and YouTube are trademarks of Google LLC. iPhone, iOS and Safari are trademarks of Apple Inc. No endorsement is implied.
