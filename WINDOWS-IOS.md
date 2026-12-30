# Choosing an iOS engine for Windows agents

Reviewed 12 December 2026, and the x86Sim parts on 30 December. The goal is to keep an Android AVD and an iOS target on one x64 PC, update a developer's app between runs, interact with controls and verify their effects. Upstream reports below describe different hosts. They do not establish how fast a specific PC will run iOS.

| Project | Local execution | Fit for this runner |
| --- | --- | --- |
| [vphone-windows 0.5.31](https://github.com/atomsprout/vphone-windows/tree/v0.5.31) | ARM64 guest on native Windows QEMU. Graphics use Vulkan. WSL2 participates in image preparation. | Current Windows integration. QMP and a compatible guest daemon let us control a prepared image, transfer a developer IPA and reuse the session. See the [app compatibility list](https://github.com/atomsprout/vphone-windows/blob/v0.5.31/docs/compatibility.md). |
| [x86Sim](https://github.com/x86sim/x86sim) | Simulator runtime on x86-64 Linux. In [WSL 2](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/USAGE.md#windows-wsl-2) it renders on the CPU until you [set up the GPU](docs/GUIDE.md#draw-on-the-gpu). | The [Studio integration](docs/GUIDE.md#using-x86sim) includes iPhone, iPad, Watch, TV and Vision Pro, plus the native hub and MCP server. On Windows it shares CPU capacity with Android. |
| [ASoftware iOS](https://github.com/alpersamur3/asoft-ios) | Windows builds for iOS 16 and 26, with different graphics paths. | iOS 26 picks up app installs on the next boot. This adds work for every build. The iOS 16 path supports installs during a session. |
| [MRHRTZ/ios-emulator](https://github.com/MRHRTZ/ios-emulator) | Experimental iOS 16 user space on XNU and QEMU. | Upstream reports touch and SpringBoard with rendering gaps. Require evidence of an install, launch, accessible UI and assertion on a target app before adopting. |
| [touchHLE](https://github.com/touchHLE/touchHLE) | Rust reimplementation of early mobile frameworks, including on Windows x64. | Useful for historical apps. The project targets the iPhone OS 2–3 and early iOS 4 generations. |
| [vphone-cli](https://github.com/Lakr233/vphone-cli) | Apple Silicon Mac. | Useful guest protocol reference. Its host requirements preclude native Windows execution. |

Apple restricts the use of its software on non-Apple hardware under the [Xcode agreement](https://www.apple.com/legal/sla/docs/xcode.pdf) and the [Developer Program agreement, section 2.6](https://developer.apple.com/support/downloads/terms/apple-developer-program/Apple-Developer-Program-License-Agreement-English.pdf#page=16). Check the applicable terms and permissions. This project distributes no Apple runtime, firmware or keys.

## What affects the time an agent spends waiting

1. **Keep the VM warm.** Use a separate target for each active agent. Reuse an existing connection for repeated installations. After detaching, use the saved QMP and guest endpoints with `attach_vphone`. Use `wait_ready` to check the guest service. Use independent test data when reusing a device.
2. **Preserve the translation cache.** [vphone-linux measurements](https://github.com/YahiaAngelo/vphone-linux/blob/main/docs/PERFORMANCE.md) show that even a 1 GiB cache filled during normal use. Mobile Runner leaves cache sizing to the upstream launcher unless explicitly overridden. [Windows 0.5.31](https://github.com/atomsprout/vphone-windows/releases/tag/v0.5.31) sizes it according to RAM. More vCPUs can slow the Android sibling. Compare two vCPUs with automatic placement using the same workload.
3. **Separate GPU support from application compatibility.** The graphics driver controls Vulkan rendering. ARM execution still requires CPU translation. An [Intel Arc A770 report](https://github.com/atomsprout/vphone-windows/issues/40) shows that a working Vulkan driver can still fail during guest memory import. Let the current launcher choose its Intel memory mode. A standalone buffer test covers only one part of startup.
4. **Measure the first visible result.** Inspired by x86Sim's accessibility snapshots, `tap_and_observe` performs one tap and polls the selected page in Rust. Reuse its tag to avoid an extra read. Follow up with a specific assertion when an unrelated animation or text change could produce a false positive. This requires a guest supporting UI inspection.

## Intel graphics under WSL2

Since 16 December 2026, x86Sim can draw on Intel graphics in WSL 2 with its own build of Mesa's Dozen driver. `mobile-runner setup x86sim --gpu` [builds and tests it](docs/GUIDE.md#draw-on-the-gpu). Upstream measured [faster scrolling and boots](PERFORMANCE.md#drawing-without-a-dedicated-gpu) on an Intel Meteor Lake laptop.

Mesa's own version of the driver is not enough. On one Intel Graphics host (8086:fd80), a local test build of Mesa 26.1.6 Dozen with X11 and Wayland rendered a 128 × 128 Vulkan triangle through Direct3D 12. All 16,384 pixels matched the reference. The device exposed Vulkan 1.2.354. The [Metal translation layer used by x86Sim 0.13.2](https://github.com/x86sim/metal2vulkan/blob/de040ff8140dc6f539cf2ac4e0da58381f84d843/crates/metal2vulkan-runtime/src/floor.rs#L1493-L1556) already required Vulkan 1.3 and features including robust image access and Bresenham lines that this driver did not expose. x86Sim no longer needs Vulkan 1.3 or those lines, and its build of the driver adds robust image access and null descriptors. The probe was isolated from Studio and the system drivers. It used no Apple software. Android Emulator and vphone-windows have separate native Windows rendering paths.

## Acceptance test

Use your own APK and compatible iOS developer build with a shared accessibility label. Adapt [the example](examples/local-pair.json). Start both targets, launch both apps, act on the shared label, verify the expected next label independently and capture both screens. Repeat on warm devices and record host CPU, memory, time to guest readiness, time to first expected label and failed actions. Report medians and p95 over repeated trials. Compare modes on the same host and guest versions. A mock transport benchmark cannot establish the result of this test.
