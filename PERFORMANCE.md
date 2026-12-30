# Running parallel mobile tests

## Per-device performance in Studio

Open **More → Performance** on a phone or select it and press **P**. Studio keeps up to three minutes of readings for the selected session in memory. It waits two seconds between requests, stops polling when the tab is hidden and clears the history when you close the panel or change devices.

![Studio in dark mode showing live CPU, proportional memory and GPU helper readings for an x86Sim iPhone beside an Android emulator](assets/screenshots/studio-performance-dark.png)

- **CPU** counts one fully occupied logical core as 100%. The first reading for an emulator can be blank while Studio establishes a baseline.
- **Memory** measures the phone's cost on the host. Linux uses proportional set size (PSS), which divides shared pages between processes. If access to mappings is restricted, Studio can use resident set size (RSS). Windows uses the working set. RSS and working sets count shared pages in full, so adding them can overstate physical memory use.
- **GPU helper** shows host memory used by x86Sim's rendering service. It excludes video memory. Several phones can share this service. Count it once when estimating the total. The panel reports unknown sharing when the engine cannot identify all users.

Studio measures the process tree of Android emulators and disposable vPhone workers it starts on Linux or Windows. For x86Sim it reads the engine's device list, which takes at least one second and can cache memory readings. On Linux, if the engine cannot read memory across user namespaces, Studio can identify the phone by its launch bootstrap path and measure the matching process tree from the host. A missing measurement appears as a dash. Attached phones, remote Appium sessions and other backends without a supported host measurement show an unavailable state.

The authenticated `POST /profile` endpoint accepts only `{"target":"pixel-1"}` with the active device's target name. Results identify the session and contain aggregate counters. Polling does not renew the device's idle timer or take its action lock.

## Reduce memory on new device starts

In Studio, open **New device** and select **Use less memory on new starts**.
This preference applies to future Android emulator and x86Sim starts in Studio,
including both sides of a pair. It leaves attached phones and other iOS
engines alone. Clear the checkbox to restore the usual launch defaults.
For one Android emulator, **Android → Launch → Startup** overrides the
preference.

- **Android** uses a cold boot with the SDK's `-lowram` hint. Image support
  varies. A headless display defaults to 40% of its native width and height,
  down from 50%. That reduces the pixel count by 36%. Density and skin
  scale together. The native window keeps its usual size. The emulator
  inherits `LP_NUM_THREADS` if set, otherwise Mesa can use two rasterization
  workers. Explicit memory, scale, camera, audio, GPU and Vulkan selections
  still apply. Use normal mode when checking native pixels or Quick Boot.
  To reduce an existing 1.5 GiB allocation, try **Android → Launch →
  Memory → 1.25 GiB** (`options.memory_mb` set to `1280` in MCP).
  Check that your app still starts and responds. Leave smaller allocations
  alone if they already work. API 37 and newer require at least 4 GiB.
- **x86Sim** asks glibc to give large temporary buffers back after use.
  This can slow down repeated screen captures. Explicit Linux allocator
  settings take precedence. On a trusted Linux or WSL host with KSM already
  scanning and system Python 3 available, a low-memory session also asks
  the kernel to merge identical anonymous pages in that process and its
  descendants. The request is best effort. Set `X86SIM_KSM=0` before
  starting Mobile Runner to skip this request. From 0.22.0, x86Sim itself
  opts every new phone in while the host scanner runs. Leave the scanner
  off to keep their pages apart. The runner never enables it. Avoid
  sharing across untrusted workloads. See
  [the launcher tests](#sharing-the-official-0210-launcher) below.
- **The optimized x86Sim fork** also requests a 3 GiB soft memory threshold
  for the phone's Linux cgroup and includes early prefetch in the same scope.
  The threshold requires a working user systemd instance.
  The kernel may exceed it, reclaim memory or slow the guest under pressure.
  The limit covers neither the entire WSL VM nor the graphics helper.
  Swap usage and the Windows working set of WSL can increase even when
  the phone's PSS falls. Compare both before enabling this for a fleet.
  Existing phones keep their boot configuration. The runner leaves feature
  presets, the hard limit, swap and global WSL settings alone.

For MCP, use the following arguments with the corresponding tool. Change
the AVD and phone names to match local devices.

| Tool | Arguments |
| --- | --- |
| `start_android` | `{"avd":"MobileRunner","read_only":true,"options":{"low_ram":true,"quick_boot":false}}` |
| `start_ios` | `{"x86sim":"iPhone 17 Pro","x86sim_low_ram":true}` |
| `start_pair` | `{"avd":"MobileRunner","android_low_ram":true,"ios":{"x86sim":"iPhone 17 Pro","x86sim_low_ram":true},"stagger_boot":true}` |

Set `MOBILE_ANDROID_LOW_RAM=1` or `MOBILE_X86SIM_LOW_RAM=1` for a runner-wide
default. Each accepts `0` to disable the default. Per-start flags take
priority. Do not combine low RAM with a forced Android Quick Boot.

A device group reserves 4,352 MiB for each x86Sim job by default, even with low RAM
enabled. On a calibrated host, set `MOBILE_X86SIM_FARM_ESTIMATE_MIB` to a
whole number from 1024 to 65536 for low-RAM profiles. Measure the actual
launcher, OS, apps and number of phones first. Include the peak cost of
startup and leave room for other programs. The group uses the estimate for
both admission and retained jobs. It still checks available memory and
keeps the configured reserve. This setting does not cap the launcher or
allocate RAM. Only the host can set it. A job with `x86sim_low_ram: false`
uses the standard estimate regardless of the host default.

If measurements show a large one-time cost for a shared launcher, set
`MOBILE_X86SIM_FARM_ADDITIONAL_MIB` as well. Choose a measured increment
from 384 MiB up to the first estimate. This only applies to low-RAM
profiles in a serial live group. A preview assumes a compatible launcher.
Each actual start requires both a successful low-RAM profile in the group
and a matching pooled MCP session. If sharing is disabled, unsupported
or unavailable, the original estimate applies. Regular test jobs always
reserve their full startup cost. The reserve still applies between boots.

Studio also discards expired preview PNGs when requests stop. The read-only
x86Sim discovery and statistics connections close after 30 seconds without
a query. The next read opens a fresh connection. This cleanup does not close
active device sessions or native controls.

For x86Sim, the first boot check verifies the entire device list and name
aliases. Subsequent checks for a device we started can read just that
profile, with `phones_list` where it takes `phone` and `cpu`, or with
`phone_status` on launchers advertising `mobileRunnerM2`. If this optional
query is rejected, the session uses the full inventory again.
Long starts back off from a 100 ms delay between checks to one second.
Where `phones_list` takes `cpu`, the delay starts at 500 ms.

On this PC the experimental service substitute could stall startup or leave
FrontBoard unresponsive even after the home screen appeared. Mobile Runner
starts x86Sim with the normal iOS services by default. Set
`X86SIM_SIMSTUBD=1` in the runner environment to opt into the experimental
substitute on builds that support it. This does not edit the installed
launcher, the device feature preset or the WSL configuration.

## Device group measurements

On 22 and 23 December 2026 we tested a 16 GiB Windows PC with WHPX. These are
observations for a small counter app on this host. Browser tabs, other
applications, swap, and cold boot costs affect how many devices fit.
Use [Device groups](docs/GUIDE.md#start-a-device-group) to check the current
budget before starting. Count a device only after it accepts input.

### Android

Mobile Runner starts the group sequentially and keeps admitted devices
awake. The test installs and launches the same counter on each guest, then
runs ten taps per round in parallel. Each tap must reach the next expected
value. A final independent snapshot must confirm the count on every guest.
The test also checks that no guest is paused, stops each owned session, and
checks the remaining sessions and emulator processes.

| Image and guest RAM | Requested | Live and verified | Taps per device | Group startup | Minimum free host RAM |
| --- | ---: | ---: | ---: | ---: | ---: |
| Android 15 AOSP ATD, 640 MiB | 6 | 6 | 30 | 258 s | 1,859 MiB |
| Android 15 AOSP ATD, 640 MiB | 8 | 6 | 100 | 287 s | 1,393 MiB |
| Android 11 AOSP ATD, 512 MiB | 8 | 3 | 100 | 203 s | 708 MiB |

The six-device runs began with 6,185 and 6,762 MiB available respectively.
The second used an experimental 512 MiB reserve. The next boot needed
1,280 MiB in addition to that reserve. With 1,537 MiB available, the
runner declined the two remaining starts. The six guests completed 600
taps. The median round after installation took about a second across all six.

The Android 11 run started with 3,655 MiB available and a 768 MiB reserve.
After three devices the fourth would have required 3,840 MiB including
startup overhead and the reserve. Available memory briefly dipped below
the reserve during boot. During the actions it stayed above 1,460 MiB.
The last proportional readings were 700 to 704 MiB per device.

Compact mode used two virtual CPUs, software graphics, one Mesa worker,
Vulkan off, a 324 × 576 display, read-only copies and cold boot. Android's
[Automated Test Devices](https://developer.android.com/studio/test/managed-devices)
omit services and hardware rendering. Use an appropriate system image for
Google services, full graphics or native-resolution checks. Lower results
from this workload cannot predict how much memory a large application needs.

- Android 15 ATD failed to reach readiness within 240 s at 512 MiB and
  within 245 s at 520 MiB. At 528 MiB, a first boot timed out at 222 s
  and a second reached readiness in 46 s, then passed 100 taps.
  Two 536 MiB guests reached readiness in 53 and 58 s and
  passed 100 taps each. A subsequent startup at that size failed with
  low-memory events before installation. At 544 MiB, two runs passed 70 and 100 taps in the
  same app. At 576 MiB one boot timed out and a second passed
  70 taps. Separate 592 and 608 MiB runs passed 50 taps each.
  The multi-device runs used 640 MiB.
  The first 640 MiB Quick Boot snapshots failed to restore with an
  inconsistent SDK memory size. See the controlled restore check below.
- Android 11 ATD timed out at 384 MiB. At 448 MiB Android reported boot
  completion but the package service failed while installing the UI reader.
  At 480 MiB both trials lost the ADB connection during the workload.
  At 484 MiB the connection failed while waiting for the launched app.
  Using the environment override, one 488 MiB guest passed 100 taps
  and two 496 MiB runs passed 70 and 100 taps. Private resident memory
  was about 660 and 670 MiB respectively. Keep the 512 MiB group default.
  In an earlier 512 MiB pilot, eight guests started in 519 seconds
  and passed the first ten taps each. The harness saw less than 512 MiB of
  free host RAM before the next round and stopped the run. Eight is not a
  confirmed steady capacity. The live group now retains a memory allowance
  for earlier guests even when Windows trims their idle working sets.

### Single Android 15 device

For each configuration we ran the same counter twice in opposite test
orders. The first cycle installed and launched the APK and checked ten taps.
The last five cycles each checked ten more taps. These are medians of the
per-run measurements. Small differences are sensitive to host activity.

| Configuration | Ready | Private resident | Private commit | Next ten taps |
| --- | ---: | ---: | ---: | ---: |
| 4233f02, Google APIs, 1,024 MiB | 46.4 s | 1,555 MiB | 1,951 MiB | 1.51 s |
| Device group, Google APIs, 1,024 MiB | 42.9 s | 1,567 MiB | 1,916 MiB | 1.73 s |
| Device group, AOSP ATD, 640 MiB | 31.4 s | 989 MiB | 1,267 MiB | 0.59 s |

The compact ATD profile reduced private resident memory by about 36%
against the original Google APIs run. With the Google APIs image unchanged,
the difference was +0.8%. The ATD comparison changes the guest image,
RAM, screen size and number of renderer workers together.

### Compact snapshots on Windows

On this WHPX machine with Android Emulator 37.3.10, the emulator increased
a requested 640 MiB to 2,560 MiB in the Android 15 hardware metadata. QEMU
still used 640 MiB. A read-only restore failed with `kvm-tpr-opt`. A separate
test with the same image, 640 MiB and the emulator's `-lowram` flag during
both preparation and restore recorded 640 MiB in the hardware and used a
640 MiB RAM image. The read-only copy restored successfully. This switch
[allows smaller guest sizes in the emulator](https://android.googlesource.com/platform/external/qemu/+/emu-master-dev/android/android-emu/android/main-common.c#1295).
It does not guarantee that the guest OS is configured as Android Go.

The isolated Android 11 test reached `sys.boot_completed` in 45.85 s at
512 MiB and a read-only copy reached it in 3.48 s. Android 15 took 40.07 s
and 3.20 s respectively at 640 MiB. Each is one observation, excluding
UI reader startup and app work. The original seed had no test app installed.
[File-backed Quick Boot](https://developer.android.com/studio/releases/emulator)
can share clean RAM pages. A RAM image on disk cannot establish how much
memory the host actually shares under load.

During a three-device Android 15 restore, ADB disconnected an earlier
guest while the others started. The runner now checks for an idle closed
reader channel before a new request. Each request permits at most one
recovery, with a five-second ceiling
within the remaining budget and no reinstall. Recovery on a later request
requires the same original APK fingerprint. Only a snapshot or an exact
wait can be retried after a lost response.
In a separate failure test we stopped the instrumentation process twice
in one disposable Android 15 guest. The next tap and counter check took
2.467 s. The original session advanced from 1 to 2. Thirty more taps took
3.047 s. After the second interruption, a fresh snapshot read 32 in 2.964 s.
A missing input acknowledgement still fails the operation so that recovery
cannot replay it. In a three-device Studio trial all three readers dropped
after the upload. The next observations recovered all three. Both selected
guests finished with 81 verified taps and the control had no test package.

### Selective installation and shared RAM

In each run we sent one 8,527-byte APK to Studio and selected guests 1
and 3. ADB package checks returned absent on all three clean ATDs before
the upload, then present, absent, present. A tap on guest 1 left the
counter on guest 3 unchanged. Both recipients completed 51 taps. The
runner released all three sessions.

| Three live guests | Upload and install | Private | Shared mappings counted in full | Proportional total | Recipients only |
| --- | ---: | ---: | ---: | ---: | ---: |
| Android 15 ATD, 640 MiB each | 3.075 s | 2,979 MiB | 214 MiB | 3,009 MiB | 2,011 MiB |
| Android 11 ATD, 512 MiB each | 2.767 s | 2,069 MiB | 216 MiB | 2,100 MiB | 1,406 MiB |

The two recipients together used 2,006.5 MiB before the upload and
2,010.8 MiB after the actions on Android 15. On Android 11 the readings
were 1,398.4 and 1,406.0 MiB. Studio's optional installation comparison
samples immediately before the upload and just after the install, without
launching the app. **Measure selected devices** samples the group on demand.

A separate browser check selected two Android 11 devices by count, then
replaced the second with the third before sending the file. The browser
sent one 8,527-byte APK to sessions 1 and 3. The second remained without
the app. Across the three QEMU processes, about 46.2 MiB of resident
shared mappings matched by executable or library file identity and offset
after installation. Those same mappings also occurred on the control.
This measures overlap in host modules. It cannot verify identical physical
page numbers. In a separate pair, Android reported app PSS of 24.05 and
19.62 MiB after 51 verified taps each. The app memory is already part of
the emulator totals.

The proportional total assigns each process a fraction of the pages it shares.
Other processes outside the group can also map these pages. These readings
cannot establish which pages belong to the APK or how much RAM a second
installation saved. The two runs use different OS images and guest sizes.

- **Windows** reads working-set page flags for each owned process on demand.
  A shareable page counts as shared only when at least two processes map it.
  The proportional estimate divides each such page by the reported number of
  users. Windows [caps this count at seven](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-psapi_working_set_block),
  which can overestimate the charge for widely shared pages. Windows
  [private commit](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex)
  tracks the commitment of the same process tree separately.
  [Trimming the working set](https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset)
  can leave the commitment unchanged. Pages may remain cached or
  [return on demand](https://learn.microsoft.com/en-us/windows/win32/memory/working-set).
  Measure again after exercising the app. A trim is optional and never
  increases the live group budget.
- **Linux** uses private, shared and PSS counters from `smaps_rollup` where
  available. The optional KSM count totals merged mappings in full.
  Swap PSS reports the proportional size of swapped pages. Neither is
  added to resident RAM. In both systems the proportional total excludes separately
  reported graphics helpers. For x86Sim, Studio also shows a separate
  estimate of the selected devices' share of helper host RAM. It divides
  each helper's PSS by its total number of users, including unselected
  devices. A missing user count stays unknown. Guest RAM, process commitment,
  working set and proportional cost measure different things.
- **x86Sim** normally supplies a proportional estimate through its device
  list. An explicit `sessions.measure` can add a breakdown. On Windows,
  one optional Python 3 process in the configured WSL distribution checks
  the selected phones' bootstrap markers, ancestry and process start times.
  It reads memory counters from `/proc` without inspecting application data.
  No device folders or command lines appear in the response. A missing
  interpreter or unreadable mapping leaves the launcher's estimate intact.
  Ordinary polling never starts this probe.
- **Storage** is separate from memory. Multiple Android copies can use a
  single base image. A selected upload sends one file to the host. Each
  platform still performs a separate install per selected guest.

Reproduce the selection check on a clean ATD with the repository's counter
APK, ADB on the path and the optional instrumentation reader. Replace the
paths and AVD name to match the host.

```sh
python tests/benchmark_farm.py target/release/mobile-runner \
  --avd MobileRunnerFarm35 --apk /builds/counter.apk \
  --reader /builds/mobile-runner-ui.apk --copies 3 --rounds 5
```

The default test requires at least three live copies. It sends the APK to
the first and last and leaves the others empty. Choose explicit recipients
before boot to test another arrangement, including a single copy or all
copies. For example, add one of these options to the command above.

- `--copies 4 --recipients 3` sends the file to copies 1 through 3.
- `--copies 4 --select 3 1 4` sends it to those three copies, in that order.
  Copy 2 stays empty. Copy 3 alone receives the first tap. Copy 4 receives
  the optional variant.

Positions are one-based indices in the original request. If a selected
copy cannot start, the benchmark stops before sending the APK. It never
promotes a control device to fill a gap. A single recipient can be used
to check distribution. Choose at least two to measure shared offsets.

The benchmark verifies that the uploaded APK matches the original file and
the single APK installed on each selected Android. An intentionally different
digest must fail without launching the app. Add `--variant /builds/counter-b.apk`
to install a second build only on the last recipient after timing. Use the same
test signer and compiled manifest, with different contents such as an extra
asset. Before opening Studio, the benchmark compares the signing certificates
with [apksigner](https://developer.android.com/tools/apksigner) when installed.
It can use the SDK build-tools JAR with Java or a native `apksigner` command
on Unix. A missing verifier prints a warning and leaves the signature check
to Android at installation. A failed verification or mismatched certificates
stop the test before any boot. The benchmark checks both file digests
on all guests and confirms that control devices still lack the package.
Reading an APK can affect the guest file cache. Run the optional comparison
after the measurements of interest.

Use `--quick-boot --trim-after-boot` with a prepared compact Android 11
or 15 AOSP ATD on Windows to require a verified trim on every admitted
copy. Check the actual number started in `farm.started`. The test fails
if the selected mode falls back to a cold boot.

To test a second trim, pass `--trim-after-warmup` and at least two rounds.
This step trims only the selected, active Windows guests after 11 verified
taps each. Compare `checks.trim_after_warmup.before` with `measured`, the
same group after the remaining taps. Inspect `checks.seconds_per_ten` for
a delay during the first round after trimming. The trim itself is timed
separately. The untouched controls keep running.

Use `--pressure-wait-ms 15000` to allow a total of 15 seconds for
temporary memory shortages between starts. The default is 4 seconds.
Inspect `farm.pressure_waited_ms` and `farm.pressure_holds` to find out
whether a run used this allowance. The reserve still applies.

`--gpu host` asks the Android Emulator to use the host driver. On a
remote Linux desktop, give the runner access to your existing display.
Use `--gpu software` to test software rendering. With either option,
the JSON saves the single GLES description reported by each guest after
timing. A null means there was no unambiguous GLES line. Check the
reported device before attributing results to a GPU.

Use `--memory-mb 1024` to set the guest size independently of its
renderer. For a fair comparison, keep the same image, display size,
worker count and input sequence. Use cold boots or matching snapshots.
`requested_options` records the recipe before the emulator fills defaults.
`boot_ms` includes the startup checks and reader setup for each copy.

Add `--profile-samples 3` to time three pinned MCP reads per stage
before installation, immediately after installation and after exercising
the app. Repeated reads wait 1.1 seconds outside the timer and require
a fresh timestamp from every selected process. The JSON includes the
runner's SHA-256 and `profile_timings` with the individual calls, median,
per-device memory readings and overlap coverage. A null overlap is unavailable. A verified zero
counts as a complete reading.

When the host is busy, set `--input-workers 2` to limit parallel
launches and input checks to two recipients at a time. Use 1 through
8 workers or omit the option to use the runner's default. All selected
devices stay live. The benchmark boots one at a time, and the upload
uses its own worker limit. Keep the input setting fixed across timing
comparisons. The results include `checks.launch_workers`,
`checks.batch_workers` and, with the idle check, `stability.workers`.
Older runners return no live width, which the benchmark records as null.

Use `--idle-seconds 90` to check the same group after a quiet interval
of 2 to 600 seconds. This leaves the devices awake and the app in the
foreground. It measures the pinned recipients at rest, verifies the
last counter value, taps once more per device and verifies the new
value. A second fresh reading follows. A process change, stale sample,
replaced session or missed input fails the check. The `stability`
section reports both counts, memory readings and the time for the
whole input batch including both checks. The extra tap is separate
from the timed rounds. A repeat install checks the new counter value.

To verify a repeat deployment, add `--check-reinstall`. After the timed
work, Studio receives the same file once more. All original recipients
must keep their process and final counter. With `--variant`, the last
recipient then receives a different APK. A pinned MCP install of the
original must update just that recipient. Other recipients must keep
their counters and the controls must still report no package. The results list
`repeat` and, with both options, `restore_original`. These timings exclude
the independent process, package and counter checks.

Use `apk_sha256` in the output to confirm the same build across trials.
Before a repeat upload or restore the benchmark compares the local file
with the first verified upload receipt. It also checks preflighted builds
before sending them. Keep both files unchanged for the whole test.

### Follow two running copies over time

On Windows, select two recipients and use `--compare-trim-ms` to trim
only the first after warm-up. Both receive the APK. The second runs the
same workload without that extra trim. Any unselected guests remain free
of the package. Replace the paths and use a clean, prepared AVD.

```powershell
python -B tests/benchmark_farm.py target/release/mobile-runner.exe --avd MobileRunnerShared30 --apk C:/builds/counter.apk --reader artifacts/mobile-runner-ui.apk --copies 2 --select 1 2 --quick-boot --trim-after-boot --compare-trim-ms 30000 --rounds 22 --check-reinstall
```

Use `--select 2 1` on a fresh pair to swap roles. Use the Android 15
template for a separate comparison. The first 11 taps establish a baseline.
The next 21 batches each add ten taps per device. With 30 seconds between
scheduled starts, the last batch starts ten minutes after the trim. An
interval of zero runs the next batch as soon as verification is complete.
Measurements and process checks can delay a batch. Read the actual times in
`checks.paired_trim.samples`. The timer for each ten taps excludes the trim,
the scheduled wait and the separate measurements.

The probe checks both session identities, activity, fresh process timestamps
and app process IDs. It checks available RAM and commit before measurements
and during long waits. A reading below the requested reserve ends the test.
These are periodic checks. Shorter dips can go undetected. The comparison
keeps private resident RAM, proportional RAM, private commit and any measured
Quick Boot overlap separate. `private_gap_mib` is the control's private RAM
minus the first copy's. `gap_change_mib` subtracts their initial gap.

The comparisons below used the 32 MiB fixture described later in this
section. When copy 1 received the extra trim, a separate test resent the
APK to alternating recipients after batches 1, 6, 11, 16 and 21. When
copy 2 received it, the CLI used `--select 2 1` and `--check-reinstall`
to resend once to both after the timed workload. Every repeat skipped
installation. Both apps kept their original processes and reached 221.
The table reports each protocol separately. The median change uses the
21 batches after the trim. Positive changes favor the trimmed copy.

| Android | Extra trim on | Control / trimmed RAM at 11 taps, MiB | At 21 taps | At 221 taps | Median gap change, MiB | Final gap change, MiB | Median s per ten taps |
|---|---|---|---|---|---:|---:|---:|
| 11, 512 MiB | Copy 1 | 353.7 / 361.7 | 363.6 / 224.1 | 214.2 / 198.7 | 50.8 | 23.5 | 1.171 |
| 11, 512 MiB | Copy 2 | 363.3 / 369.0 | 364.4 / 102.3 | 176.1 / 171.3 | 57.8 | 10.5 | 1.169 |
| 15, 640 MiB | Copy 1 | 440.8 / 452.7 | 442.3 / 170.7 | 448.8 / 421.2 | 49.2 | 39.5 | 0.641 |
| 15, 640 MiB | Copy 2 | 452.9 / 436.9 | 453.6 / 263.1 | 335.3 / 214.0 | 53.6 | 105.3 | 0.547 |

The initial advantage shrank in every trial. The controls also lost
resident pages. On the second Android 15 pair, control RAM fell by
176 MiB between 141 and 151 taps. The adjusted gap then favored the
control by 137 MiB. The final private commit of each
trimmed guest stayed within 3 MiB of its initial reading. Size the group
using the active workload and the commit budget.

With the extra trim on copy 2, the median overlap across both devices
was 37.3 MiB on Android 11 and 40.5 MiB on Android 15 over the 21 batches.
This describes matching shared offsets in the startup image. We installed
the test APK after restoring the copies. Its contents were absent from
that image. See [the separate test with identifiable app pages](#identifying-the-test-apps-pages).

### Adding recipients during a live test

Four disposable Quick Boot devices stayed awake on the 16,017 MiB Windows
host. Each round sent the same 33,575,309-byte APK once with the package
check enabled. The devices joined in order 4, 1, 3, 2. Only the new device
installed the file and received taps. ADB checked the package list and the
original process IDs. MCP checked SHA-256, app status and each visible count.
All counters remained independent. The last upload to just 2 and 4 left
the app running on 1 and 3 as well.

| Android | First four uploads, seconds | Unchanged pair, seconds | Private RAM before → after trim and reuse, MiB | Private commit before → after, MiB |
|---|---|---:|---|---|
| 11, 512 MiB | 3.128 / 3.709 / 2.413 / 2.953 | 0.331 | 1,510 → 737 | 3,748 → 3,748 |
| 15, 640 MiB | 5.406 / 2.046 / 1.963 / 2.167 | 0.300 | 1,785 → 1,064 | 4,035 → 4,035 |

For both systems, counters in device order went from 5, 9, 7, 3 to
15, 19, 17, 13 after a group trim, a six-second pause and ten more taps
per app. Private RAM and commit cover all four emulator process trees.
These are individual runs. The drop in resident memory does not create
the same amount of commit headroom. It cannot be attributed to APK sharing.

A separate Edge test used the first 2, then 3, then 2 of four devices on
each OS. The three clicks produced three uploads, with 2, 1 and 0 installs.
Studio verified the three running builds and reported no app on device 4.
Two initial Android 15 runs ended during independent ADB verification.
The complete Android 15 run needed seven extra read attempts. The benchmark
counts these in `adb_read_retries`. Only the package list and counter PID
queries can wait for a transient loss of the same emulator. The guest
selection, file uploads, launches and gestures never repeat for this reason.

Two further trials kept two Android 11 and two Android 15 copies active
in the same Studio, swapping the template order between trials. Selecting
4 and 1 together added the app to 1, kept the process on 4, and left 2
and 3 empty. After all four had joined, resending to 2 and 4 took 0.318
and 0.532 seconds with no installations. Both trials ended at 15, 19, 17,
13 taps. To measure matching Quick Boot offsets, select each pair from
one template separately. The two versions used different backing files.
The combined private RAM and commit readings still cover all four guests.

### Restored devices under load

All measurements below used disposable AOSP test images on the same
16 GiB Windows PC. The same runner and APK performed 200 verified taps,
waited 30 seconds, then verified ten more. We compared separate starts
without a trim and with one explicit Windows working set trim after the
first ten taps. These are individual runs. The final readings include the
last ten taps, well after the immediate drop.

| One Quick Boot copy | Private resident MiB | Private commit MiB | Median next 10 taps | Last 10 taps after idle |
| --- | ---: | ---: | ---: | ---: |
| Android 11, 512 MiB | 543.7 → 238.0 | 934.2 → 938.1 | 1.142 → 1.145 s | 1.152 → 1.150 s |
| Android 15, 640 MiB | 579.6 → 360.2 | 998.1 → 963.3 | 0.508 → 0.517 s | 0.507 → 0.556 s |

Private resident memory fell by 56.2% and 37.9% in these runs. Windows
can still fault pages back in. These percentages do not predict how many
guests can run. Both the available physical RAM and commit limit matter.

For a separate concurrency test we kept every Android 11 session live.
The launcher booted one copy at a time, prepared two apps at a time and
ran at most eight matrix workers at once. We checked 100 taps per device
plus ten after the same idle interval. Every device kept its session,
reached 110 and shut down. Measurements include one explicit trim per
guest after ten taps. The first and last samples here describe different
points in that workload.

| Live copies | Total verified taps | Private MiB after 10 each | Private MiB after 110 each | Final private commit MiB | Last group of ten per device |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 8 | 880 | 4,284.3 | 1,341.6 | 7,494.3 | 1.281 s |
| 10 | 1,100 | 5,425.7 | 1,567.8 | 9,316.1 | 2.352 s |

The ten-device run started with 7,761 MiB available and reached a sampled
low of 1,271 MiB. The eight-device run reached 2,345 MiB. The ten-device
result is a tested high point for this counter workload. Leave additional
headroom for browsers, heavier apps and repeat runs. A queued matrix row
does not count as another live device.

### A prepared app and opt-in startup trims

We ran two Android 11 tests per delivery method on the same host with
five live 512 MiB AOSP ATDs, two setup workers and 110 verified taps each.
The same APK was either installed once in a dedicated writable template
before the trials or sent in one group upload after each clean restore.
The test verified every installed APK and compared the SHA-256 digests of
the source RAM image and userdata overlay before and after the group.
The SDK rewrote snapshot metadata on restore. The payloads stayed identical.

| Median for five live copies | Delivery and first ten taps each | Private MiB after reuse | Final commit MiB |
| --- | ---: | ---: | ---: |
| Clean template and one upload | 17.226 s | 875.4 | 4,698.0 |
| Template with the app installed | 5.578 s | 777.3 | 4,385.9 |

These timings exclude preparing the template, booting, hashing and
instrumentation. They include launching the app. Each group received one
explicit working set trim after the first ten taps. Different templates
can keep different system pages resident. The gap cannot be attributed
solely to the installed APK. The result applies to this small test app.

The following separate pilot requested eleven copies of the prepared
template from the same runner build, with a 768 MiB reserve, one serial
boot at a time and no additional trim after launching the app. Each
admitted device completed 100 actions, stayed live for 30 idle seconds
and passed ten more actions. The last batch used up to eight workers.

| Android 11 pilot | Initial free MiB | Live | Final private MiB | Final commit MiB | Final ten taps per device |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary live group | 5,357 | 6 | 2,788.1 | 5,261.9 | 1.156 s |
| Trim after each restore | 5,483 | 10 | 2,493.7 | 8,781.3 | 2.267 s |

These are single observations from the initial implementation. The
subsequent version checks the exact process handle that maps the file
throughout the trim. Trimming a launcher alone cannot lower the estimate.
The setting defaults to off. Windows can fault pages back in and the
larger group uses more commit. A heavier workload may need fewer copies.

The live preview still requires the regular boot estimate before each
start. Only a verified restore and successful trim reduce the retained
physical estimate to 320 MiB for Android 11 or 384 MiB for Android 15.
Both are workload estimates. The initial Windows commit budget charges
the full 1,152 or 1,280 MiB per live copy respectively. Current headroom
is checked again between starts. See [the Studio steps](docs/GUIDE.md#trim-windows-copies-at-startup).

The Android 15 check used the same preinstalled counter, a 640 MiB
AOSP ATD, seven requested copies and a 768 MiB reserve. Each accepted
copy again passed 110 taps including the idle check. A cold fallback
or an unverified trim keeps the regular reservation.

| Android 15 | Initial free MiB | Live | Final private MiB | Final commit MiB | Final ten taps per device |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary live group | 3,956 | 3 | 1,649 | 2,947 | 0.886 s |
| Trim after verified restore | 3,883 | 5 | 1,997 | 4,894 | 0.667 s |

This single pair measures capacity under the available headroom. There
was no additional trim. Private resident RAM per active copy fell from
550 to 399 MiB. The larger group still used more RAM and private commit.

### Live capacity with a second trim

A second test requested 12 Android 11 copies of one prepared template at
512 MiB each. Both runs reserved 768 MiB of host memory and trimmed the
active working sets after 10 inputs per device. The only configured
difference was whether each successful restore also triggered a trim.
All admitted guests completed 200 verified taps, 30 seconds idle and
another ten taps. Up to eight workers dispatched input. Every guest
remained live throughout the exercise.

| Startup trim | Initially available MiB | Live | Boot time s | Total taps | Final private MiB | Final private commit MiB | Last ten s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Off | 6,810 | 8 | 38.17 | 1,680 | 1,155.4 | 7,041.3 | 1.154 |
| On | 6,864 | 12 | 71.85 | 2,520 | 1,805.0 | 10,567.0 | 2.274 |

This pair admitted 50% more devices. The larger group also took longer
to start and to complete the last round. The extra private commit matters
even when Windows reports substantial available RAM. A separate staged
test kept 13 devices live in groups of 4, 4, 2, 1, 1 and 1. They completed
2,730 taps, with 1,876.9 MiB private resident and 11,421.4 MiB private
commit at the final check. The next group did not fit the budget.
These counts apply to a small test app with its own clean template.

On Android 15 we requested ten 640 MiB copies of the clean image,
then sent one 8,527-byte APK to all admitted copies. Both runs used the
second trim after ten inputs, the same idle interval and the same reserve.
We verified every installed copy against the original APK after the idle
check. There were no sessions left after either shutdown.

| Startup trim | Initially available MiB | Live | Boot time s | Total taps | Final private MiB | Final private commit MiB | Last ten s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Off | 6,850 | 7 | 51.88 | 1,470 | 1,781.8 | 7,145.8 | 0.728 |
| On | 7,015 | 10 | 113.30 | 2,100 | 2,572.2 | 10,086.1 | 1.883 |

The second run kept 43% more devices active. Windows had as little
as 1,006 MiB available. The ten-device group completed the first upload
in 7.27 s. The independent probe observed 46.27 MiB of shared snapshot
offsets across all ten after boot and 24.28 MiB after 200 taps. MCP
returned an initial 44.11 MiB and omitted the later measurements. A
missing sample is unknown, never a zero. Keep spare capacity for other
apps and repeat tests with the intended workload.

### Time to inspect memory on live devices

Windows now collects one process tree per measurement request and
reuses a buffer for working set metadata. For selections of at least
six guests, one extra worker can scan virtual memory mappings when
a second CPU is available. The overlap check keeps its three-second
limit. It requires a full verified mapping on every selected guest.
The entire MCP request includes other work outside that limit.

We timed `sessions` calls with the same pinned set throughout each
run. Each phase has three observations. Times in seconds are medians,
including the combined median over all nine calls. Both versions ran
210 verified taps per device with the same 30-second idle check. The
Android 11 template already contained the counter. Android 15 received
the counter by group upload after the first phase. Both versions used
the startup trim, the trim after ten taps and a 768 MiB reserve.

In the table we waited 1.1 seconds outside the timer before each call
and checked that every process reading had a new timestamp. Each
selection also required a new scan of the mapped files. We compared
commit `61ebb16` to the build with the Windows profiler in `bd797b2`.

| OS | Live | Profiler | Initially available MiB | Ready s | After 200 taps s | After idle and ten more s | All calls s | Complete overlap |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Android 11 | 8 | Before | 5,804 | 1.914 | 1.781 | 1.798 | 1.821 | 9/9 |
| Android 11 | 8 | After | 5,593 | 0.932 | 0.881 | 0.883 | 0.883 | 9/9 |
| Android 15 | 6 | Before | 5,358 | 1.205 | 1.053 | 1.176 | 1.176 | 9/9 |
| Android 15 | 6 | After | 5,130 | 0.649 | 0.557 | 0.628 | 0.622 | 9/9 |

All 36 calls returned a complete overlap for their selected devices.
The median measurement took 52% less time on Android 11 and 47% less
on Android 15. This is one pair of runs per platform on a shared host.

We also ran the same workloads in the opposite order, calling
`sessions` three times back to back at each stage. The median of
the nine calls changed from 1.838 to 0.885 s on Android 11 and from
1.120 to 0.634 s on Android 15. Consecutive requests can reuse recent
process counters for one second. The overlap itself is never cached.

Each pair used the same group size, APK, reader, emulator and boot
settings. Other host workloads varied. The time savings apply to the
measurement request. The input latency and the number of admitted
guests are separate results.

### What the copies actually share

Three Android 11 copies restored one 512 MiB image. Studio sent the APK
to copies 1 and 3. The second stayed clean. Here are all three, including
the unselected control. The standalone probe ran immediately after MCP.

| Stage | MCP overlapping MiB | Independent Windows probe MiB |
| --- | ---: | ---: |
| Before upload | 59.65 | 59.53 |
| Installed | 53.19 | 53.36 |
| After 51 taps on each recipient | 49.40 | 49.25 |

The Windows probe checks the file identity and compares full contiguous
views using [VirtualQueryEx](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtualqueryex)
and [mapped file names](https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-getmappedfilenamew).
It intersects resident offsets that Windows reports as shared, once per
offset. The samples are sequential. They cannot establish identical
physical frames or isolate the RAM saved by the APK.

A separate clean template held build A at counter zero before saving.
All three read-only copies inherited the same APK checksum and opened
at zero. They had 60.32 MiB of matching shared startup offsets. Tapping
only the first produced 1, 0, 0. Installing a different APK with the
same package name on the third produced A, A, B by checksum. A fresh
fourth copy still inherited A at zero. A template includes app data, so
use a clean test profile with no personal accounts.

### Identifying the test app's pages

A second fixture used a 32.02 MiB APK with a 32 MiB read-only file and an
8 MiB mutable buffer. Every 4 KiB block contained distinct synthetic data.
For each Android version we compared three clean Quick Boot copies receiving
one group upload against three copies with the app already open in the
saved image. Each condition ran twice in reverse order on the second pass,
using the same executable and APK. Every device checked the data on each
tap and verified its own counter after 100 taps, 30 seconds idle and ten
more taps. No manual or automatic trim ran in this comparison.

| Three active copies | Method | Start to app ready | Final private MiB | Final commit MiB | Last ten taps per copy |
| --- | --- | ---: | ---: | ---: | ---: |
| Android 11 | One upload | 28.41 s | 1,663.7 | 2,827.6 | 1.205 s |
| Android 11 | Preloaded | 15.99 s | 1,422.9 | 2,636.0 | 1.192 s |
| Android 15 | One upload | 38.40 s | 1,662.8 | 3,048.4 | 0.684 s |
| Android 15 | Preloaded | 16.54 s | 1,665.4 | 2,927.7 | 0.647 s |

These are medians for the group. Startup covers boot, any installation
and launch, and the initial screen checks. Preparing the templates is a
one-time cost outside this interval. Preloading reduced the delay on both
versions. On Android 15 the difference in private memory reversed between
runs. There was no consistent saving in resident RAM.

We repeated the one-upload test with one working set trim after ten taps
on each of the three active copies. Each cell below represents the median
of two runs per setting. The final readings followed 110 taps per copy,
including ten after a 30-second idle period.

| OS | Trim after warmup | First ten after warmup s | Last ten s | Final private MiB | Final private commit MiB |
| --- | --- | ---: | ---: | ---: | ---: |
| Android 11 | Off | 1.185 | 1.205 | 1,663.7 | 2,827.6 |
| Android 11 | On | 1.363 | 1.187 | 547.7 | 2,820.0 |
| Android 15 | Off | 0.599 | 0.684 | 1,662.8 | 3,048.4 |
| Android 15 | On | 0.979 | 0.645 | 654.1 | 2,999.7 |

Resident private memory fell by 67% and 61% respectively. The first
ten taps after trimming took longer. Private commit fell by less than
2% on either OS. These trials used the same APK and group size but
different amounts of available host RAM. Trimming evicts pages and
does not demonstrate that devices share the APK.

The lab matched complete synthetic blocks in a dedicated stopped test
image. While the copies ran it checked only Windows working set metadata
at those offsets. It counted each distinct block at most once across
all three copies. There was a separate tap to read every page before
the first write. Each device then changed one byte per buffer page in
sequence and checked that it still had the expected private state.

- On Android 11, 2,047 buffer locations were resident in all three views
  after the read. None were marked shared across the full group.
- On Android 15, after the read, Windows reported common offsets for
  1,619 and 1,633 distinct file blocks (6.32 and 6.38 MiB). By the last
  check these counts were zero and nine. Only eight and ten buffer blocks
  overlapped after the read.

A block can appear in the Android file cache or at multiple locations in
the saved state. Pages can move or be reclaimed between observations.
Treat these results as overlap at specific times, never as guaranteed
savings per install. Keep a working allowance for each active copy.

A separate run of `tests/benchmark_farm.py` selected the first and last of
three compact copies and enabled both new checks with `--rounds 5` and
`--variant`. Each copy received a verified startup trim. Both recipients
had to keep the same process and counter at 51 on the repeat. A changed
build with the same manifest then went to the last device. The final MCP
step restored the original there, preserving the first counter. The middle
device remained empty.

| Single 32.02 MiB submission | Initial group install | Check both again | Replace just the changed build |
| --- | ---: | ---: | ---: |
| Android 11 | 3.066 s | 0.358 s | 1.844 s |
| Android 15 | 5.700 s | 0.490 s | 1.170 s |

These are single observations per OS. The repeat still uploads and hashes
the entire file once. Only confirmed byte matches skip installation.

On 27 December 2026 we repeated the three-copy test on Windows with
`--rounds 10 --select 1 3 --profile-samples 3 --check-reinstall`, the
second build and an admission reserve of 1,320 MiB. Both recipients
passed 101 taps each. Slot 2 remained empty. Only slot 3 changed when
we sent B and again when we restored A. The first counter stayed at
101. Our initial pair of fixtures had different signing certificates.
Android rejected the update and we excluded that trial.

| Quick Boot | First upload | Same file again | Median per ten taps | Private MiB | Common snapshot MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Android 11 | 4.517 s | 0.305 s | 1.153 s | 745.0 | 42.8 |
| Android 15 | 3.747 s | 0.375 s | 0.590 s | 898.0 | 51.6 |

Each timed round covered both recipients. The last sample after the
taps sums their private resident memory and counts common Quick Boot
offsets once. It excludes the empty control. All three samples per
stage had complete offset comparisons. Hashes of the template virtual
disks, configuration and saved RAM stayed unchanged. The SDK refreshed
`snapshot.pb`. Both runs closed all three copies.

We also exercised explicit recipient lists with four disposable copies and
a separate trim after 11 taps. Each selected app reached 51 before the
repeat. The first requested recipient alone received the first tap.
We checked all four package inventories before and after each delivery.

| OS | Positions in order | Empty control | First upload | Same file again | Restore build A on last recipient |
| --- | --- | ---: | ---: | ---: | ---: |
| Android 11 | 1, 2, 3 | 4 | 5.097 s | 0.536 s | 1.624 s |
| Android 15 | 3, 1, 4 | 2 | 7.757 s | 0.373 s | 1.228 s |

For the three selected Android 15 copies, MCP measured 50.5 MiB
of common Quick Boot offsets before the upload, 52.5 MiB after the
upload and 18.2 MiB after 51 taps each. The corresponding app processes
had 65.8, 65.1 and 59.1 MiB of guest PSS in device order. Copy 2 had
no package or process. The guest readings are part of the emulator
footprint. The overlap covers the entire image, so its change cannot
be assigned to the APK.

In another Android 11 run we selected positions 4, 2 and 3 out of four.
The first upload took 6.032 s. A repeat took 0.606 s and all three
processes kept Count 71. Restoring the original on copy 3 alone took
2.112 s. Copy 1 stayed empty. With `--profile-samples 3`, all nine
memory calls returned a complete overlap. Median times were 0.694 s
before installation, 0.571 s after installation and 0.560 s after input.

A separate three-copy test used `--select 2` on Android 15. The middle
copy alone received the app in 3.243 s. The repeat took 0.227 s and kept
Count 51. After the variant, restoring the original took 1.288 s. Both
other copies remained empty.

An earlier Android 15 attempt lost the original counter process before
the repeat check. A new group completed the entire sequence shown above.
When testing other apps, check that they stay in the foreground and
that any variant has the same signer. A build from another signing
key failed the replacement test even with a matching manifest.

### Sharing the M2 launcher connection

The Linux test opened either two or eight MCP clients using the local
M2 launcher, queried the inventory in parallel five times, read each
launcher process once from `smaps_rollup` and released every connection.
No phone was started. Each row gives the medians of four runs. We used
both run orders and excluded a warm-up. Startup includes the MCP handshake.

| Clients | Processes | Combined PSS | Private resident | Startup | Inventory round |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 2 | 22.99 MiB | 10.11 MiB | 252 ms | 8.55 ms |
| 2 | 1 | 17.96 MiB | 17.82 MiB | 157 ms | 9.15 ms |
| 8 | 8 | 43.16 MiB | 24.53 MiB | 716 ms | 15.57 ms |
| 8 | 1 | 19.36 MiB | 19.22 MiB | 165 ms | 16.88 ms |

The proportional cost fell by 5.04 MiB for two clients and 23.80 MiB for
eight. Fewer processes can increase the pages classified as private when
only one process still maps a library. The inventory rounds were slightly
slower. A shared connection affects only the launcher. Each running
simulator still needs memory for its own services and apps.

To repeat on Linux, select an isolated launcher using `MOBILE_X86SIM_BIN`
and set `X86SIM_MOBILE_RUNNER=1`. Run the following in a shell once with
`MOBILE_X86SIM_SHARED_MCP=0` and again with `1`. Use a direct executable
or a wrapper that replaces itself with the executable.

```sh
MOBILE_BENCH_CLIENTS=8 MOBILE_X86SIM_SHARED_MCP=1 \
  cargo test --locked launcher_processes -- --ignored --nocapture --test-threads=1
```

### Sharing the official 0.21.0 launcher

On 26 December 2026 we ran the [Linux 0.21.0 release](https://github.com/x86sim/x86sim/releases/tag/v0.21.0)
in WSL 2 with eight **powered-off** test profiles. Each client opened a
session, then all clients requested the inventory together five times. We
measured the combined proportional resident memory (PSS) of only the
launcher processes. Neither iOS nor a test app was running. These numbers
cannot predict the number of phones that fit in RAM.

The repeatable test below used four runs per configuration after a warm-up,
alternating separate (A) and shared (B) connections in ABBA and BAAB order.
The table reports median totals per trial. Each trial's inventory latency
is the median of its five concurrent rounds. Startup includes the handshake.

| Clients | Processes | Combined PSS | Private resident | Startup | Inventory round |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 2 | 22.21 MiB | 7.63 MiB | 125 ms | 1,021 ms |
| 2 | 1 | 18.48 MiB | 18.34 MiB | 91 ms | 1,025 ms |
| 8 | 8 | 40.94 MiB | 23.63 MiB | 220 ms | 1,037 ms |
| 8 | 1 | 18.45 MiB | 18.31 MiB | 91 ms | 1,025 ms |

At eight clients, one shared process saved 22.49 MiB (55%). An earlier
independent series on the same host measured 39.60 to 16.09 MiB (59%).
At two clients the savings were 3.72 and 3.45 MiB. Pages that only one
process still maps can be counted as private. Compare PSS across runs.

Stock 0.21.0 samples CPU for about a second during a full inventory.
On one unmodified MCP connection, four simultaneous direct requests
completed after 1.04, 2.02, 3.02 and 4.02 seconds. Mobile Runner gathers
concurrent boot checks for up to 5 ms, then sends one request. A new
check that arrives after dispatch always gets a later sample, including
after a start or stop. Separate sessions can opt out of sharing with
`MOBILE_X86SIM_SHARED_MCP=0`. The M2 fork keeps its single-device status
query. No application data or guest state is shared by the connection.

#### Simultaneous GPU startup

On 0.21.0, simultaneous starts can each create a helper before the first
helper is visible. [Upstream fixed this race after the release](https://github.com/x86sim/x86sim/pull/977).
When several simulators share the same cold inventory, Mobile Runner lets
one start immediately. The others take one more fresh reading and repeat
the device checks before acting. A visible simulator helper skips this
delay. Devices with Metal disabled or a different GPU can still start.
The extra poll can cost about a second on this release.

The launcher decides which devices can share. In **Performance**, read the
GPU helper's device count (`gpu_shared_by` over MCP). After the phone reaches
its home screen, the same tile can show how the GPU receives guest buffers.
`gpu_buffers` is `shared`, `mixed` (some copies) or `copied`. An early
"Shared" status can mean that no frames have been submitted yet. Mobile
Runner omits this field until the simulator is running at home or in an
app and the driver reports a known mode. **Controls → Buffers** shows
the driver's explanation. Sharing a helper and sharing its buffers are
separate measurements.

#### Capture buffers and page merging

The capture trial used a synthetic 1206 × 2622 BGRA pattern in a
[SIMFB ring](https://github.com/x86sim/x86sim/blob/v0.21.0/docs/protocols/SIMFB.md).
It called the real MCP PNG encoder 20 times per process, with
`settle=false` and KSM opt-in disabled on both sides. Timings include
the local client decoding the response and base64. We sampled PSS after
200 ms of inactivity. All 160 PNGs at each size had the same SHA-256.
Each number is the median of four trial medians or end measurements.

| Output | Default PSS | Low RAM PSS | Default capture | Low RAM capture |
| --- | ---: | ---: | ---: | ---: |
| 402 × 874 | 31.70 MiB | 17.82 MiB | 9.06 ms | 14.27 ms |
| 1206 × 2622 | 19.38 MiB | 17.61 MiB | 37.62 ms | 38.83 ms |

We used the 256 KiB threshold from [upstream's allocator change](https://github.com/x86sim/x86sim/pull/968).
This is an opt-in tradeoff. Repeated small previews can take longer. The
test measures one MCP process, so a shared process only saves this cost once.

A separate check inspired by [upstream's KSM change](https://github.com/x86sim/x86sim/pull/976)
compared four low-memory launchers with and without process-wide opt-in.
The host scanner was already running. Two enabled trials each reported
47 merged pages per process, or 188 mappings in all. Linux reported 141
extra mappings of the same pages, equivalent to 564 KiB on this 4 KiB
page host before accounting for scanner overhead. Neither disabled trial
had any merged mappings in the measured processes. This experiment used
launcher processes only. In a live group, compare the process-wide opt-in
count and the merged mappings in **Performance**. A process can share
individual regions even if it did not opt in across its entire address space.

To repeat the launcher and capture measurements on Linux, supply the
extracted official AppRun and a disk-backed scratch directory. The script
creates a private temporary profile and uses no Apple runtime. Omit
`--probe` for captures only. Add `--smoke` for a short functional check.

```sh
mkdir -p target "$HOME/scratch"
cargo test --locked --no-run --message-format=json > target/runner-build.jsonl
probe=$(python3 - target/runner-build.jsonl <<'PY'
import json, sys
with open(sys.argv[1]) as log:
    binary, = [r["executable"] for r in map(json.loads, log)
               if r.get("executable") and r["target"]["name"] == "mobile-runner"
               and r["profile"]["test"]]
print(binary)
PY
)
python3 -I tests/benchmark_x86sim_launcher.py \
  "$HOME/.local/lib/x86sim/0.21.0/AppRun" "$HOME/scratch" \
  --probe "$probe" > launcher.json
```

#### Starting a group without the CPU sample

A stock launcher up to 0.23.0 measures CPU for a second in every inventory,
also while Mobile Runner waits for a phone to boot. x86Sim has since added
two options to that call. One skips the sample and the other reads a single
device. The [0.23.0 patch](setup/x86sim/README.md#optional-ios-service-routing-for-0210-022-and-0230)
includes them. On 29 December 2026 we compared the stock and the patched
0.23.0 launcher on a 4-core Linux host.

**No iPhone was started.** Both launchers read eight powered-off test
profiles. A proxy between Mobile Runner and the launcher then reported each
started phone as ready after a fixed time. The table shows one live group of
three phones per row, started one after the other.

| Simulated boot | Host processes | Stock total | Patched total | Saved per phone | Status reads per phone | Launcher CPU per phone |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 7.9 s | about 100 | 29.60 s | 24.97 s | 1.5 s | 8 → 17 | 0.04 → 0.05 s |
| 8.5 s | about 100 | 29.55 s | 26.56 s | 1.0 s | 8 → 18 | 0.04 → 0.05 s |
| 9.1 s | about 100 | 33.46 s | 28.17 s | 1.8 s | 9 → 19 | 0.05 → 0.06 s |
| 8.5 s | about 2,600 | 30.67 s | 26.23 s | 1.5 s | 8 → 17 | 0.41 → 0.46 s |

The first three pairs ran side by side, the last pair one after the other.
In those three pairs a start took 1.3 to 2.0 s longer than the simulated
boot on the stock launcher and 0.3 to 0.4 s longer on the patched one. The
saving does not grow with the boot time, so it matters most for fast starts
and long groups.

Every status read walks the host's process list. The CPU sample keeps those
reads a second apart. Without it, Mobile Runner waits at least 500 ms
between them while a phone it started boots, and reads only that phone.
A read of every device also asks each open phone whether its input answers.
No phone was open during this test, so repeat it with a live group before
relying on the gain.

Phones that boot at the same time share the stock launcher's reads. With the
patch each of them has its own, so the launcher uses more CPU. We requested
eight starts at once, with a simulated boot of 8.5 s. By default two of them
run at a time. Each pair ran once, side by side.

| Host processes | Stock total | Patched total | Status reads | Launcher CPU |
| ---: | ---: | ---: | ---: | ---: |
| about 100 | 49.35 s | 35.58 s | 48 → 141 | 0.29 → 0.46 s |
| about 2,600 | 42.98 s | 35.17 s | 40 → 133 | 2.09 → 3.74 s |

### Measuring translated pages across live simulators

In Studio select two or more live x86Sim sessions and choose **Measure
selected devices**. MCP clients can pass just those session IDs in
`sessions.measure`. The group measurement `translated_overlap_mib`
compares matching resident offsets in the same file on Linux and WSL 2.
It is repeated on each selected row. Count it once. Some of a phone's
other pages can also be shared, including pages in Apple's dyld cache.

The check includes translated images, relocated code, indexes and
[the 0.21 dispatcher prelude](https://github.com/x86sim/dynarmic/blob/385206266abdbbb409d4381cfdd76f7a1d840527/src/dynarmic/backend/x64/a64_emit_x64.cpp#L1361-L1382).
A private write to a mapped file can leave the file name unchanged.
The probe compares device and inode plus the file offset and checks
the page flags in each process. It ignores anonymous, swapped and
exclusive entries. It never uses physical page numbers or reads guest
memory. A phone counts an offset once even when many processes use it.

The result is a sample over time. Zero means the comparison ran and found
no common resident pages. An unavailable comparison leaves the ordinary
memory readings usable. Typical causes include inaccessible page flags,
no matching files, a changing process tree or a collection timeout. The
probe expects little-endian Linux, 4 KiB pages and `/usr/bin/python3`.
It stops the comparison after two seconds, or if a phone exceeds 131,072
distinct offsets or 1,024 blocks of 4,096 pages. Large offsets do not
allocate the space before the first block.

#### Cost of the comparison

The first probe allocated a Python tuple for every distinct resident
page. The version in `1c2ed9b` combines flags in blocks and keeps the intersection
across phones. These are measurements of the **counter** with artificial
proc files on Windows, Python 3.12.16. They exclude the guest, Python
startup and WSL. Each phone had two readers, with distinct virtual
addresses and duplicate offsets. The overlap was identical across runs.

| Profiles | Pages per reader | Common pages | Before | After | Peak allocations before | After |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 8,192 | 16 MiB | 22.23 ms | 4.23 ms | 2,234 KiB | 87 KiB |
| 2 | 65,536 | 128 MiB | 131.18 ms | 6.25 ms | 15,098 KiB | 210 KiB |
| 8 | 65,536 | 128 MiB | 585.50 ms | 26.70 ms | 15,104 KiB | 621 KiB |

The table shows medians of 18 timed calls per version in ABBA order,
nine per pass after warm-up. Two additional calls per version measured
peak traced Python allocations separately. The allocation pass disables
the time limit to accommodate tracing. Timed runs keep the deadline.
To repeat from a POSIX shell at the repository root, use a temporary
copy of the earlier probe.

```sh
mkdir -p target
git show 279e7a9:src/profile/x86sim/rollup.py > target/before-rollup.py
git show 1c2ed9b:src/profile/x86sim/rollup.py > target/block-rollup.py
for file in target/before-rollup.py target/block-rollup.py \
            target/block-rollup.py target/before-rollup.py
do
  python3 -I -B tests/benchmark_x86sim_rollup.py "$file"
done
```

#### Skipping blocks that are already accounted for

With many readers on a phone, comparing every mapping can reread the
same offsets. Each additional phone now consumes a list of the offsets
still common to all previous phones. Readers only need to examine blocks
with at least one outstanding candidate. The probe still verifies file
mappings and process identity, even when it skips a block. It retains
at most 131,072 offsets in 1,024 sparse blocks. The comparison can
finish with fewer reads on large and repetitive mappings.

The same Windows protocol with **16 readers per phone** compared
`1c2ed9b` with this change in A, B, B, A order. Each result is the
median of 18 timed calls. Both versions produced the same intersection.
The warm-up and tracing passes run outside the production time limit.

| Profiles | Pages per reader | Common offsets | Before | After | Peak allocations before | After |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 8,192 | 16 MiB | 37.62 ms | 41.93 ms | 98 KiB | 97 KiB |
| 2 | 65,536 | 128 MiB | 60.30 ms | 54.07 ms | 220 KiB | 220 KiB |
| 8 | 65,536 | 128 MiB | 242.59 ms | 161.61 ms | 662 KiB | 593 KiB |

The largest case was 33% faster, while the smallest was 11% slower.
These timings cover the Python comparison alone. Real groups also pay
for reading process statistics and can exceed the two-second comparison
window. Add `--readers 16` to the benchmark and use `1c2ed9b` as the
baseline to repeat this comparison.

### A smaller translation cache for a test runtime

A phone can reuse translated code from other devices on the same runtime.
x86Sim 0.21.0 includes training from the release alongside local recordings.
Even its `hot` scope can translate a whole untrained system app. See
[the planner](https://github.com/x86sim/x86sim/blob/v0.21.0/tools/launcher/core/src/aot.rs#L607-L674)
and [the component filter](https://github.com/x86sim/x86sim/blob/v0.21.0/tools/launcher/core/src/aot.rs#L1438-L1447).

On iOS 27.3 (24C64) the same 43 local recordings produced these builds.
Each used the same placement and translator. The last build resumed after
a host reserve stop.

| Training and selection | Linked components | Main file length | Allocated on ext4 |
| --- | ---: | ---: | ---: |
| Release and local, default selection | 1,338 | 1,111.2 MiB | ~807 MiB |
| Local, including 17 untrained apps | 350 | 754.6 MiB | ~402 MiB |
| Local, only components with recorded blocks | 333 | 115.0 MiB | ~67 MiB |

These are sparse files. The first build finished its main image but the
disk reserve guard interrupted creation of the relocated copy. The last
build used **137.6 MiB** including its relocated map, index and prelude.
With two more recordings from a longer boot, the selection grew to 458
components and the files used 244.6 MiB. Both totals exclude recordings
and compiler intermediates. A smaller file can push translation work back
to the running processes. Measure interactive readiness, app latency and
PSS on the same workload before choosing a cache.

#### Repeat with a private catalog

Use the official Linux 0.21.0 AppRun with a dedicated test catalog. First
exercise the apps and system services of interest and stop every device.
Collect recordings from a single runtime. The cache can contain code seen
by any phone using that build. Keep its contents private. The following
example uses an existing 24C64 test profile. Set the phone name, paths and
build to match your catalog.

```sh
launcher="$HOME/.local/lib/x86sim/0.21.0/AppRun"
phone='Test iPhone'
export X86SIM_DATA="$HOME/test-phones" X86SIM_CACHE="$HOME/test-code"
mkdir -p "$HOME/scratch"
work=$(mktemp -d "$HOME/scratch/translation.XXXXXX")
python3 -I tests/benchmark_x86sim_cache.py "$launcher" "$phone" \
  "$X86SIM_CACHE/jc-24C64" "$work/trial" --build
```

Omit `--build` for the plan alone. Use a new destination for every run.
The command copies placement and stub metadata, reads local training
directly and passes the selected names to one worker. It rejects ambiguous
substring matches. It checks the completed build against the full selection
before naming the cache directory. It leaves the original cache in place.

Some runtime tables already contain application paths. The 24B8117
release table has three. By default, x86Sim removes those rows when it
[builds the system image](https://github.com/x86sim/x86sim/blob/v0.21.0/tools/launcher/core/src/appcache.rs#L119-L134).
The benchmark now omits them from the private copy before planning so
the plan and the image have the same ID. It preserves those rows for
`X86SIM_APP_AOT=1` or `sync`. Any further change to either placement
table invalidates the run.

To test this result with a separate run of the same offline catalog,
set `X86SIM_CACHE="$work/trial"`, `X86SIM_AOT_AUTOUPDATE=0` and
`X86SIM_APP_AOT=0` in the launcher's environment for that run only.
The [MCP start path](https://github.com/x86sim/x86sim/blob/v0.21.0/tools/launcher/core/src/instance.rs#L1524-L1537)
discards `X86SIM_A64_JITCACHE_DIR` and chooses the directory by runtime build.
Changing the cache root can also create a fresh compatibility prefix.
Expect a partial image and a recommendation to rebuild missing components
when comparing it with the release's default plan. Check the mapped files
in running processes before attributing any change to the new image.

#### Live mappings and a controlled comparison

A Windows test with the official 0.21.0 release used CPU rendering with a 1 GiB
memory limit for a private iPhone 17 Pro, its launcher and helpers. The
session reused the iOS 27.3 runtime and the 333-component image.
During startup, 28 processes mapped the same
translated code file, index and prelude. Summing their resident
mappings gave 54.3 MiB. The same mappings accounted for 15.2 MiB
proportionally. A second reading gave 60.5 and 21.1 MiB. These
figures describe one boot. They show how summing resident mappings
counts some pages multiple times. A low disk reserve on Windows
ended that trial at the Apple logo.

A controlled MCP test used three isolated process trees on Linux
with one file reader per tree. Each mapped one 2 MiB code file and the same
512 KiB index. Two also mapped the same 512 KiB prelude. The last
mapped a different prelude and made private writes to the first
128 code pages. With native Linux and Windows clients,
the new probe measured
3 MiB for the first two, 2 MiB across all three, and 2 MiB for
the last and the first. It omitted the field for a single selection.
Reversing the original pair gave 3 MiB. One earlier Windows baseline
reading with all three was only 0.5 MiB. A separate direct check found
384 shared code pages and 128 private code pages in the third reader.
The baseline rerun gave 2 MiB. Use repeated samples when comparing
workloads. Estimating device capacity requires a separate load test.

#### Two interactive iPhones with and without a trained system image

On a Linux host with eight vCPUs, a Tesla T4, 31.3 GiB of RAM, no swap
and KSM off, two iPhone 17 Pro profiles ran iOS 27.2 (24B8117) with
the official 0.21.0 release. Both used fast display fidelity, slim jobs,
the low-memory launcher and a shared GPU helper. We disabled prefetch,
automatic system rebuilds and app translation for all four runs. We used
the same prepared profiles, the same counter IPA and the same user
namespaces. A fresh device takes substantially longer to initialize.

We ran A, B, B, A. **A** used local recordings without a system image.
**B** used a separate pretranslated system image built from 90 recordings
with the script above. One worker linked 703 components in 39.8 seconds
and excluded nine untrained components. The main image and maps
occupied 611.6 MiB, excluding compiler intermediates and recordings.
Both SpringBoard processes mapped the same translated file, index and
prelude. The build was outside the timed sessions.

| Measurement | A | B | Change |
| --- | ---: | ---: | ---: |
| Startup per prepared phone | 21.21 s | 10.26 s | −51.6% |
| Reinstall on both phones | 5.56 s | 4.11 s | −26.1% |
| Idle PSS for both | 3,074 MiB | 1,383 MiB | −55.0% |
| Active PSS for both | 3,431 MiB | 1,575 MiB | −54.1% |
| Separate GPU helper estimate, active | 134 MiB | 135 MiB | +0.9% |
| Whole test including measurement and teardown | 89.38 s | 66.54 s | −25.6% |

Each run verified 10 increments on both devices, one extra on the first,
then 11 and 10 independently. It checked the sessions were empty after
shutdown. PSS is the sum of proportional resident memory across the
selected devices. It excludes the separate GPU helper and GPU VRAM.
Each entry averages two run results. Startup uses the median of two
devices per run and memory uses the median of three readings per phase.
These tests quantify the effect of adding a trained image to a catalog
without one. A catalog with a complete release image has a different
baseline. These short trials do not predict the footprint of a heavier
app or the capacity of a Windows host.

### Two iPhone 17 Pro profiles on iOS 27.3

We compared the same counter on private WSL profiles with the same
runner and installed runtime. The launcher used separate device scopes.
Startup includes an eight-second readiness probe per profile. Timing and
RAM are sensitive to host load, background jobs and cache state. The slim
configuration changes several settings at once, including the service list.
Some notification or other background services may be absent.

| Workload | Startup s | Next 10 taps s | Phone PSS MiB | Private MiB | Swap PSS MiB | Active WSL MiB | WSL peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| One phone, standard jobs, 3,072 MiB target | 82.02 | 3.045 | 1,307.4 | 943.3 | 373.6 | 5,333.7 | 5,525.3 |
| One phone, slim jobs, 2,560 MiB target, no device swap | 46.97 | 2.534 | 1,012.2 | 698.9 | 0.0 | 4,314.1 | 4,392.7 |
| Two phones, slim jobs, 2,560 MiB each, swap allowed | 208.76 | 2.511 | 1,790.9 | 1,289.9 | 1.2 | 6,409.5 | 7,064.0 |

The memory columns show medians during work except for the peak column.
Phone scope totals exclude the separate graphics service. They are
already inside WSL. The paired test started both profiles sequentially
with independent headroom checks, outside the standard group admission
budget. One profile was starting for the first time. The Windows low
point was 712 MiB available. Keep a larger reserve for normal work.

One IPA upload took 16.44 s to install on both. Both reached 50 verified
taps. One further tap affected only the first phone, confirmed at 51
and 50 using fresh trees and screenshots. Both mapped the same translated
code file and index. Across 17 samples, the WSL-wide median KSM profit
was 278.26 MiB. This includes other processes and sharing within a phone.

A further pair used two private iPhone 17 Pro profiles on iOS 27.3,
slim jobs, a 2,048 MiB per-phone soft target, a 2,432 MiB limit, swap and
Metal. We temporarily paused the first while the second booted. Both were
active before installation. They reached 51 and 50 again. Delivery to
both took 12.12 s. The median round of ten taps per phone took 2.21 s.
The entire WSL VM reached 6,329 MiB and Windows had as little as 831 MiB
available. These results include a warm cache and different start
conditions. They do not isolate a gain from changing the memory target.

The MCP readings for translated files in that pair went from 16.75 MiB
before installation to 34.36 MiB after installation and 22.26 MiB after
input. An independent mapping check later found 24.33 MiB. The overlap
includes runtime translations and the index. It does not isolate code
from the IPA. We also verified two separate installed executables with
identical bytes. Their main code section matched the one in the archive.

For a separate selection test we left the original app on both profiles
and used a second test app with a distinct bundle identifier. It was
initially absent from both. We selected just the first pinned session and
sent one 7,458-byte IPA in 13.28 s. Fresh `app_status` calls confirmed it
only on the first. One x86Sim MCP process served both profiles. Windows
headroom fell below the test reserve after installation, so we stopped
before input. Another repeat stopped during the input test. Treat two
phones as an experimental peak on this PC. Use one for routine work.
A single phone using slim services at the 2,048 MiB target completed
100 taps with 5,227 MiB available before the WSL test harness started.
Its peak WSL working set was 4,458 MiB. The same settings hit the
reserve on a busier host. With the normal service list and the 2,048 MiB
soft target alone, the phone reached readiness after 101 seconds. The
IPA installed but the first exact tap could no longer find its target.
The 3,072 MiB trial with normal services also had a failed boot. Neither
of these attempts counts as a working device.

On both Windows with WSL and native Linux the probe can inspect Linux
[page flags](https://docs.kernel.org/admin-guide/mm/pagemap.html)
for those runtime translations. A separate two-process WSL test mapped
a four-page file. The reader counted 16 KiB of common resident offsets,
then 12 KiB after one private write. The original file was unchanged.
No page frame numbers or guest memory contents are needed.

With a 1,536 MiB target, 1,920 MiB device limit, slim jobs, Metal off
and device swap disabled, the iPhone failed to reach an interactive home
screen within 236 seconds. A separate 1,920 MiB target experiment was
stopped by the Windows headroom guard. Neither trial counts as a working
phone. All settings were temporary and confined to the lab profiles.

### Live groups on x86Sim 0.21.0

#### Linux with a Tesla T4

These trials used 8 vCPUs, 31.3 GiB visible RAM, no swap, no KSM and
iOS 27.2 (24B8117). Each phone used an independent iPhone 17 Pro
profile, fast display fidelity, slim jobs and shared graphics. We
disabled nine background features and automatic image rebuilds.
We measured resident phone memory as PSS. The GPU helper is counted
once and reported separately. Video memory and the system page cache
are outside the PSS comparison.

We ran the same two prepared profiles four times per experiment in
A, B, B, A order. Each run installed the test counter on both devices,
verified ten increments each, one extra on the first phone, separate
screens and a clean stop. Each result below averages two runs. For each
run we took the median of two startup times and three PSS measurements
per phase. We excluded image compilation. The targeted system build used
90 local recordings and took 39.8 s to produce 703 components.

| Baseline and comparison | Boot per phone | Install both | Idle PSS | Active PSS | GPU helper |
| --- | ---: | ---: | ---: | ---: | ---: |
| No prebuilt system image | 21.21 s | 5.56 s | 3,074 MiB | 3,431 MiB | 134 MiB |
| Targeted in the first test | 10.26 s | 4.11 s | 1,383 MiB | 1,575 MiB | 135 MiB |
| Full local build with 1,728 components | 10.73 s | 4.71 s | 1,349 MiB | 1,521 MiB | 139 MiB |
| Targeted in the second test | 10.33 s | 4.17 s | 1,392 MiB | 1,570 MiB | 143 MiB |

Pretranslation cut active PSS by 54.1% against the missing-image
baseline. The targeted image used 3.2% more PSS than the full build in
the second test. A smaller file is useful for storage. Measure memory
and latency with the intended app before replacing a full cache.

The following groups used the targeted image. Larger tests used
prepared copies. We checked installation separately. During one
eight-phone trial, four profiles already had the app. A group install
on profiles 1 through 6 left 7 and 8 untouched. Installing on 7 and 8
individually then took the receipt count from 6 to 7 to 8. Profile
copies used distinct file identities for the counter executable.

| Live | Active PSS | Shared GPU helper | Verified taps | Minimum available at checks |
| ---: | ---: | ---: | ---: | ---: |
| 2 | 1,575 MiB | 135 MiB | 21 | 27,981 MiB |
| 4 | 3,084 MiB | 165 MiB | 41 | 26,218 MiB |
| 8 | 5,938 MiB | 215 MiB | 81 | 22,537 MiB |
| 16 | 10,198 MiB | 290 MiB | 177 | 17,112 MiB |
| 24 | 13,905 MiB | 381 MiB | 265 | 12,367 MiB |
| 32 | 17,468 MiB | 458 MiB | 353 | 7,886 MiB |
| 35 | 19,025 MiB | 482 MiB | 386 | 5,745 MiB |

At 16 and above we verified an extra tap per device after four
15-second rest periods. Every row required all selected devices ready
on one launcher sample, three active readings and an empty inventory
of live sessions after shutdown. The 32-phone run with a full system
build passed the same 353 inputs with 17,829 MiB active PSS and a 456
MiB helper. The groups had different first-boot histories.

A probe can time out on groups this large. Missing overlap data is
unknown even when all PSS readings are complete. Keep the memory
reserve and x86Sim load limit in place. The live group can wait between
starts for a transient load spike using its shared pressure budget.
It refreshes the device and memory readings before attempting a start.
It never replays an unconfirmed start.

#### Windows 11 with WSL 2

We used one group budget for the worker and its children. The profiles
ran iOS 27.3 (24C64) with iOS service routing enabled, CPU graphics,
fast display fidelity, slim jobs and a local system image built from
45 recordings. The quota of four CPUs and the memory limits applied to the
group. The WSL column is the increase in the Windows working set of the
**whole VM** from the start of that trial to its sampled peak. It
includes kernel work and compressed swap. The PSS values describe the
three active samples. They exclude the GPU helper and swapped-out pages.

| Live | High / max MiB | WSL increase MiB | Windows minimum free MiB | Active PSS MiB | Common translation offsets MiB | Verified taps |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 1,536 / 1,664 | 1,917 | 2,008 | 350 | 13.99 | 23 |
| 3 | 2,000 / 2,240 | 2,728 | 1,415 | 471 | 14.03 | 34 |
| 4 | 1,856 / 2,112 | 2,806 | 1,020 | 437 | 17.54 | 45 |
| 5 | 1,792 / 2,064 | 3,358 | 838 | 671 | 9.43 | 56 |

The group of five used a single 134 MiB GPU helper. Its median round
of five taps took 1.90 s. After more than a minute at rest, all five
accepted input with their counters intact. The group's logical swap
charge reached 3,077 MiB. The WSL zram device used up to 939 MiB of
physical memory at the checks. Those are different counters, and the
zram device is shared by the VM. Never add either one to the Windows
working set. The shared offsets are a lower bound for translated
runtime files, separate from PSS and independent app data.

Two early trials with separate budgets hit the 790 MiB host guard.
At a 1,472 MiB high threshold and 1,792 MiB maximum the five home screens
appeared but the first app failed its accessibility check. A six-phone
run was interrupted. The table counts only verified groups. These
figures depend on other Windows apps, file cache and boot history.
A smaller admission estimate cannot make a memory-limited host faster.

### Where the time goes with many iPhones open

On December 29, 2026 we profiled groups of 8, 24 and 44 phones on a Linux
container with four CPUs. Mobile Runner and the x86Sim 0.23.0 launcher
were the real programs. The phones were stand-ins with the process count,
control group and answers of a phone, but without iOS. The delays and the
CPU time below are therefore those of the tools. A real phone adds its
own. To measure one, run
[the group benchmark](setup/x86sim/README.md#measure-a-live-group-awake-asleep-and-when-it-wakes)
on the host that runs x86Sim.

| Cost | Before | Now |
| --- | --- | --- |
| CPU of the phones at rest | 0.11 core each ([upstream](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/LIMITS.md)), so 4.8 cores for 44 | 0 for each phone that sleeps |
| Tap on 24 phones at once and wait for the new label, median | 883 ms with four MCP workers | 330 ms with 16 |
| `wait_for` a label that shows after 400 ms, median | 797 ms | 410 ms |
| Redraw after an agent's call on a phone at rest until Studio shows it, 8 or 24 phones | median 1.0 to 1.9 s, worst 3.2 s | median 0.2 s, worst 0.5 s |

At rest Mobile Runner and the launcher used no measurable CPU with any of
these groups. The automatic pause froze a phone in 28 to 64 ms and woke it
in 6 to 35 ms.

What remains, by weight:

- A screenshot right after a verified step takes about 620 ms instead of
  20. The launcher waits 600 ms for more movement on a screen that is
  already still. This needs a change in x86Sim.
- A labelled tap reads the element tree twice and holds the finger for
  80 ms, together about 130 ms. Test shorter holds on real phones first.
- `sessions` with `measure` for 44 phones takes about five seconds of CPU
  time. Studio only asks for it when you click **Measure selected
  devices**.

### Drawing without a dedicated GPU

x86Sim can draw on a GPU built into the processor. In WSL 2 this takes
[one setup command](docs/GUIDE.md#draw-on-the-gpu). Without a usable GPU,
the processor draws the screens while it also translates the apps.

x86Sim's authors [measured both](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/USAGE.md#windows-wsl-2)
on a laptop with an Intel Meteor Lake processor under WSL 2, on 16 December
2026. We have not repeated this on our own laptop yet.

| Intel Meteor Lake, WSL 2 | On the CPU | On the built-in GPU |
| --- | ---: | ---: |
| Scrolling Settings | 13 images/s | 24 images/s |
| Boot, once the caches are filled | 40 s | 32 s |

The first boot on the GPU took about two minutes. In a separate run,
preparing one image while the GPU still draws the last one raised
scrolling from 33 to 43 images/s. x86Sim now does this by itself in WSL 2.

A GPU in WSL 2 cannot read the phones' memory, so x86Sim copies what they
draw. We forced the same copies with `MTLVK_NO_IMPORT=1` in the test below.
They took 2 ms more CPU time per image and 72 MiB more memory per phone.
With **Detail → Reduced**, the extra memory was 33 MiB.

If the CPU has to draw, fewer pixels and effects help most. On
December 30, 2026 we timed x86Sim 0.23.0's graphics helper on four cores
of a 2.3 GHz Xeon, with three drawing threads. A small client sent it a
scrolling list with two translucent bars, at the size of an iPhone 17 Pro.
There was no iOS, so compare the rows with each other and not with a real
phone.

| Scrolling list | CPU time per image | Cores used at 30 images/s |
| --- | ---: | ---: |
| Full detail | 36 ms | 1.14 |
| Opaque bars | 22 ms | 0.72 |
| Drawn at 2x instead of 3x | 20 ms | 0.60 |
| Both, like **Detail → Reduced** in Studio | 12 ms | 0.46 |

With several phones, full detail soon falls behind. Reduced detail at
30 Hz still kept up with six lists scrolling at once.

| Lists scrolling at once | Full detail, 60 Hz | Reduced detail, 30 Hz |
| --- | ---: | ---: |
| 2 | 31 images/s each, 2.5 cores | 30 images/s each, 0.9 cores |
| 4 | 15 images/s each, 2.5 cores | 30 images/s each, 1.8 cores |
| 6 | 10 images/s each, 2.5 cores | 30 images/s each, 2.3 cores |

The official release draws at up to 60 Hz. For the 30 Hz column, set
`SIMFB_HZ=30` before you start Mobile Runner, or use the
[patched launcher](setup/x86sim/README.md#optional-ios-service-routing-for-0210-022-and-0230)
with `X86SIM_MOBILE_RUNNER=1`. At 60 Hz, two lists in reduced detail took
1.5 to 2 cores instead of 0.9.

x86Sim 0.23.0 also has a new CPU driver, vrooom instead of lavapipe. In
three rounds of the same test, both took the same CPU time for the list.
Swiping between Home Screen pages took 38% more with vrooom, and a small
animation 15% less. The helper used 50 to 90 MiB more memory with vrooom.

To compare on your computer, scroll the same list for ten seconds on each
setting while `mobile-runner x86sim --phone NAME fps 10` counts the images.

## Live device group results

On December 27–28, 2026 we tested a small counter app on Linux hosts
with 32,096 MiB of RAM, eight virtual CPUs, KVM and a Tesla T4. Each
group ran on one host. The [Studio screenshots](assets/screenshots/README.md#live-device-group)
show separate sessions with lighter workloads. For example, the
[36-device grid](assets/screenshots/studio-group-36.png) shows 31 iPhones
and five Android devices. We verified 20 taps on eight of them. A group
sample after the capture measured 20.04 GiB of host memory, including
one shared graphics helper. This excludes browser and video memory.

| Workload | Result |
| --- | --- |
| 12 iPhones, x86Sim 0.22.0 | Enabling the density preset reduced active PSS including one GPU helper from 7,850 to 6,234 MiB (20.6%). We reversed the order on a second host. |
| 44 iPhones, x86Sim 0.22.0 | Three runs passed 485 inputs each. Active memory including the helper ranged from 19,553 to 19,605 MiB. |
| 44 iPhones, x86Sim 0.22.1 | With the app preinstalled, 485 inputs passed at 19,628 MiB. A separate reinstall run fell below the reserve before input. |
| Three standard Android 15 emulators | With 1,024 MiB per guest instead of 2,048, active host PSS fell 40.4% to 4,500 MiB. Median cold start took 6.8 seconds longer. |
| 12 standard Android 15 emulators | Two concurrent app launches and eight input workers passed 1,224 inputs including a check after 90 seconds of rest. Active PSS was 17,823 MiB. |
| 31 Android 15 automated test devices (ATDs) | Two runs passed 3,162 inputs each at 640 MiB per guest. Active group PSS was 24,350 and 24,099 MiB. Each device kept its count through a matching APK upload. |
| 34 Android 15 ATDs | With [shared snapshot pages](#when-android-copies-share-a-ram-image), 3,468 inputs passed at 19.04 GiB. Two requests for 35 devices stopped at 34. |
| 43 Android 11 ATDs | Two of three runs passed 4,386 inputs each at 20.91 and 20.93 GiB with 512 MiB per guest. The first run failed a counter check. |

Use the [device group guide](docs/GUIDE.md#start-a-device-group) to start with a
small group. We kept 5,120 MiB free for the host during the Android
capacity tests. The 28-device run left about 8,373 MiB available.
One Android 15 ATD passed a cold test with 512 MiB, but preparing a
writable snapshot timed out after 224 seconds. We kept 640 MiB for
Android 15. Use standard images for visual checks. An ATD can return a
black frame while its element tree works. We excluded one run when a
standard emulator exited during input. The runner now removes a
confirmed exit from its session list.

On iOS 27.2, the [density preset](setup/x86sim/README.md#a-density-preset-for-small-foreground-apps)
changes background services. Photos exited on one phone during the
mixed test. The 44 installed counter executables had identical bytes
and distinct file identities. Each profile retained separate app data.
The [device group benchmark](tests/benchmark_farm.py) checks selective
installation and shared Android snapshot pages.

### When Android copies share a RAM image

On one Mobile Runner build (`faf74b6`), two clean Android 15 ATD
templates used 640 MiB per guest and software graphics. Each group
passed 3,162 inputs including a check after 90 seconds of rest.

| 31 Android 15 devices | Serialized snapshot | File-backed snapshot |
| --- | ---: | ---: |
| Group startup | 159.88 s | 400.64 s |
| Active host PSS | 23.53 GiB | 17.44 GiB |
| After resume | 23.54 GiB | 17.54 GiB |
| Ten inputs per device | 4.78 s | 4.39 s |

Active PSS was 25.9% lower in the file-backed run. The two templates
used separate hosts of the same type, so the comparison cannot isolate
the effect of the format. We measured 117.56 MiB of resident offsets
common to all copies before installation and 109.68 MiB under load.
PSS already accounts for shared pages. The emulator disabled this
format by default on Linux for stability. We tested it on a disposable
template. Mobile Runner leaves the emulator default in place.

We then tested [Count verified shared RAM](docs/GUIDE.md#count-verified-shared-ram-on-linux)
with a higher host reserve. One host had 5,011 MiB left for the group
with the option off and 5,008 MiB with it on. Five of six started
with the default settings. With the option on, a 270 MiB allowance
for the sixth start let all six run. Each admitted device passed 101
inputs. The option only affects admission. It does not create shared
pages or restrict how much memory a running app can use.

With a 5,120 MiB reserve, Studio estimated that 32 Android 15 devices
would fit before sharing. All 34 requested devices started in 438.25 s
on build `ccbe517`. The last two decisions used allowances of 1,844 and
1,904 MiB respectively. These values apply to separate starts.
Active PSS was 19.04 GiB. The group passed 3,468 inputs and responded
in 0.58 s on the first round after 90 seconds of rest. Sending the
same APK again preserved all 34 counters at 102.

Two further requests for 35 Android 15 devices stopped at 34 with
`FARM_LOW_MEMORY`. The host had 30,489 and 30,558 MiB available
at startup. Both runs kept the 5,120 MiB reserve, sent no APK to the
incomplete group and released all sessions. The RAM image hash stayed
the same. Capacity depends on the workload and available host memory.

#### Android 11 with 512 MiB per guest

We ran ten Android 11 ATDs on one host.
We restored a serialized template, a file-backed template, then the
original serialized template again. Each group passed 1,020 inputs,
including resume after 90 seconds. All counters stayed at 102 after
we sent the identical APK with duplicate detection enabled.

| Ten Android 11 devices | Group startup | Active PSS | Median time for ten inputs per device |
| --- | ---: | ---: | ---: |
| Serialized, first run | 49.73 s | 7,058 MiB | 1.883 s |
| File-backed | 109.74 s | 5,148 MiB | 1.883 s |
| Serialized, repeat | 45.97 s | 7,054 MiB | 1.880 s |

The file-backed group used 1.86 GiB less RAM than the mean of the two
serialized runs, a 27% reduction. It took about a minute longer to
start. We measured 148.38 MiB of resident snapshot pages common to
all ten devices under load. The RAM files retained their original
SHA-256 hashes. The median hides one 7.30 s batch on the final run.

One larger Android 11 trial restored all 43 copies. Each counter
responded to the first input, but device 18 did not confirm the expected
value in the next batch. We excluded this trial from the verified capacity results.

On the repeat, the host had 30,463 MiB available at startup. The initial budget
allowed 38 devices before measuring any shared pages. With the Linux
option on, 43 started in 512.80 s and passed 4,386 inputs. Active PSS
was 20.91 GiB with 137.52 MiB of resident snapshot pages common to
all devices. The first input round after 90 seconds of rest took
1.12 s. Resending the identical APK preserved all 43 values at 102.

On a different T4 host, a third trial started with 30,518 MiB
available. The initial budget again covered 38 devices. With measured
sharing, all 43 started in 540.45 s and passed 4,386 inputs. Active PSS
was 20.93 GiB with 135.26 MiB of resident snapshot pages common to
all copies. The first round after 90 seconds of rest took 1.05 s.
Resending the identical APK preserved every counter at 102. Both
successful trials kept a 5,120 MiB reserve in the admission budget.

### Can one installation affect a different device?

On 18 copies of the same Android 11 template, we uploaded one 8,663-byte
APK to the odd-numbered devices. All nine passed 918 inputs in total.
The app was absent on the nine even-numbered devices at every check.
We sent a different build to device 17 alone and checked both APK
digests on all 18 devices. Restoring the original changed only device
17. The other eight recipients kept their processes and counts of 102.

The nine recipients shared 153.19 MiB of resident snapshot pages
before installation and 145.83 MiB under load. This measures the
common RAM image. Android kept separate writable storage for each
copy. In Studio, choose [Install on selected devices](docs/GUIDE.md#start-a-device-group)
to use the same workflow.

## Checking performance before merge

The Linux job in [test.yml](.github/workflows/test.yml) compares the release
binary with the pull request base on the same host. On a branch push it uses
the previous tip when available. Manual runs use the default branch. The
comparison runs before installing an Android image. It uses a simulated ADB
transport and an x86Sim stdio fixture, so the timings cover the runner and
its transport. No Apple runtime or personal device is required.

Each of four neighboring pairs starts fresh processes in alternating order
(`ABBABAAB`). Each process warms up once, then performs eight verified
`wait_for.expect.visible` matrices with a final page and a separate
`snapshot`. Missing or incorrect results fail immediately. A regression
fails the job if at least three pairs exceed both the relative and absolute
allowances below.

| Metric | Relative allowance | Absolute allowance |
| --- | ---: | ---: |
| Android fixture median latency per operation | 35% | 8 ms |
| x86Sim fixture median latency per operation | 35% | 0.5 ms |
| Runner PSS after the measured block | 20% | 1 MiB |
| Extra backend reads in the block | 0% | 0 |

The same Linux job also starts a read-only Android 35 AVD with the UI
reader. It verifies three warm-ups and 20 increments, each followed by an
independent accessibility read and a fresh 384-pixel preview. Ten extra
read-only expectations measure page reuse separately. The report includes
median and nearest-rank p95 timings plus an emulator process-tree memory
sample. A frozen preview, a missing memory reading or a failed assertion
fails the job. Live timings are reported without a timing gate because
hosted KVM speed varies. Download `performance-linux` for the JSON reports.

Run these checks locally from the checkout root with two Linux release
binaries, or run the live Android measurement with a configured SDK and a
dedicated AVD.

```sh
python3 -B tests/benchmark_regression.py /path/to/base target/release/mobile-runner \
  --output artifacts/performance/fixtures.json
bash tests/build_android_fixtures.sh
MOBILE_ANDROID_UI_APK="$PWD/artifacts/mobile-runner-ui.apk" MOBILE_ANDROID_UI_TAP=1 \
  python3 -B tests/benchmark_counter.py target/release/mobile-runner MobileRunner \
  artifacts/counter.apk --report artifacts/performance/android.json
```

For iOS device timings and memory, use a dedicated installed x86Sim
profile with [the live benchmark](setup/x86sim/README.md). The hosted
fixture cannot measure the runtime's memory or its graphics helper.

## Live Studio recordings

The [38-second demo](assets/demo/mobile-runner-showcase.mp4) combines three live Studio recordings on a Linux host with an NVIDIA T4. Devin sent device actions through MCP to an Android 15 emulator running [Runner Browser](docs/GUIDE.md#browse-the-web-on-a-test-emulator) and an x86Sim iPhone running Safari. A scripted pointer operated **Take over**, **Hand back** and **Performance** in Studio.

The iPhone stopped updating during the Google search. We restarted x86Sim and opened the Google results URL before the second take. The edit cuts waiting time and skips brief blank preview frames while keeping gestures at their original speed.

In a [separate counter test](assets/demo/studio-counter.mp4), the agent sent ten taps per device. The first four rounds alternated between devices and the last six ran in parallel. Each tap was sent once. The agent verified all twenty expected counts through accessibility. The preview measurement ends on the browser animation frame after the updated count appears in the decoded image. Studio requested previews up to four times per second.

| Device | Median tap to verified count | Median tap to Studio preview | Slowest preview |
| --- | ---: | ---: | ---: |
| Android | 287 ms | 680 ms | 836 ms |
| iPhone | 587 ms | 1,431 ms | 5,028 ms |

These are [individual observations from one run](assets/demo/studio-counter.json). The timings exclude model inference and apply to this counter app and host.

## Reproducing the x86Sim tests

The following sections describe December 2026 runs with dedicated test
profiles, including experiments with the 0.16.0 launcher. Runtime, hardware
and memory limits affect the results. For a current installation, follow
[the setup guide](docs/GUIDE.md#using-x86sim). The mixed benchmark checks
both devices after each isolation tap and stops on a missed assertion.

Run `python3 -B -m unittest discover -s tests -p 'test_*.py'` to check the
benchmark calculations, host memory accounting and clone checks with
local fixtures. These tests run without a mobile runtime or a device.

## Android and x86Sim on one Linux GPU host

**December 17, 2026.** On a Devin machine with eight CPU threads,
31 GiB RAM and an NVIDIA Tesla T4, the [native Linux benchmark](setup/x86sim/README.md#native-linux-with-a-dedicated-gpu)
completed **40 verified increments per device** in the timed phase.
One Mobile Runner server with two MCP workers kept both devices running.
Each request found the current counter, tapped it once, waited for the
exact next label and returned the accessibility page containing it.
The client also checked that isolated taps left the other app unchanged.
Including warmup and isolation, Android finished at 41 and iOS at 42.

| 20 rounds per mode | iPhone median / p95 | Android median / p95 | Both verified, median / p95 |
|---|---:|---:|---:|
| Sequential | 239 / 774 ms | 109 / 166 ms | 350 / 944 ms |
| Parallel | 238 / 484 ms | 112 / 155 ms | **238 / 485 ms** |

Parallel submission reduced the median for both results by 32% and
the p95 by 49% on this host. Nineteen parallel rounds took under
500 ms and all 20 finished within 675 ms. The slowest sequential round
took 2,114 ms. The client alternated submission modes and balanced
the first target. Each p95 is the 19th ordered observation out of 20.
The timed phase took 15.1 s. This short counter test excludes model
inference, network travel to the VM, video, and deployment. It measures
neither FPS nor sustained performance in a complex app.

The Android 15 x86_64 AVD used KVM, two online cores, 2,048 MiB,
a 432 × 768 display, host OpenGL and the opt-in instrumentation tap
path. The iPhone 16 profile used iOS 27.2, x86Sim 0.16.0 with the
experimental launcher, lean features, fast display and the built-in
HID service. x86Sim converted the device IPA. Both renderers appeared
on the same GPU. Each OS kept its own app storage and memory. One
controller and one physical GPU served both devices.

### Startup and resource use

The measured run used a previously provisioned iOS profile and a
precompiled system image. iOS took 24.4 s to start and 17.1 s to install
the app. The first verified increment took 307 ms. Android started in
35.9 s. Its app installation (688 ms) overlapped a read-only iOS check
(45 ms). The next isolated iOS increment took 259 ms. Both apps had
passed isolation checks 87.8 s after preflight. The full run, including
shutdown, took 105.9 s. Keeping the same sessions open amortizes setup.

The minimum sampled Linux `MemAvailable` was 26,747 MiB over the full
run. The timed phase averaged 16.1% host CPU utilization. Swap use was
zero. The run disabled the x86Sim boot retry and idle service termination
on this high-memory machine. A previous run with idle termination enabled
recorded a 16.7 s first isolated iOS action and was interrupted by a host
restart. The full run took place after that restart, so the difference
cannot be attributed to that setting alone.

Initial provisioning required an accessible NVIDIA X display, `ip` and
`unzip` in the relevant environments. A fresh simulator needed a watchdog
restart and a separate SpringBoard restart before it became interactive.
The table excludes provisioning and all incomplete attempts. The Linux
and Windows runs use different hardware, renderers, memory policies and
input paths. Compare submission modes within each run.

## Android and x86Sim on one Windows PC

**December 17, 2026.** A single Windows Mobile Runner process controlled
an Android 15 emulator and an iOS 27.2 x86Sim phone together. Both stayed
active during the comparison. One `run_matrix` call per target tapped
the current count, waited for the exact next count and returned the UI
page that confirmed it. The client checked the count on that page.
It never retried a gesture. See the [mixed benchmark procedure](setup/x86sim/README.md#one-android-and-one-iphone).

| 20 rounds per mode | iPhone median / p95 | Android median / p95 | Both verified, median / p95 |
| --- | ---: | ---: | ---: |
| Sequential | 485 / 735 ms | 719 / 1,359 ms | 1,199 / 2,554 ms |
| Parallel | 484 / 657 ms | 915 / 1,234 ms | **921 / 1,243 ms** |

Both devices passed **40/40** measured increments. The two counters
ended at 42 and 41 after the warm-up and independence checks. Parallel
submission reduced the median time to finish both by 23% and the p95
by 51%. Android's individual median increased. Twelve of 20 parallel
rounds finished within one second, and the slowest took 1,442 ms. The
client alternated mode order and balanced which phone went first.
All times exclude model inference and video. This small, local UI
workload does not establish app-wide latency or FPS. The original client
timestamped individual replies at 15.625 ms resolution on Python 3.12.
Combined timings used the high-resolution performance counter, now
also used for individual replies.

### Setup and first interaction

The Core 7 350 PC had 16 GiB RAM. Android used a read-only 432 × 768
Pixel AVD, WHPX, host graphics without Vulkan, one vCPU, 1,536 MiB RAM,
ADB input and the persistent instrumentation reader. The iPhone 16 used
the phase 2 launcher described below, CPU graphics, a 2,500 MiB device
cap and a 2,640 MiB shared cap including the launcher. Each matrix can
reuse its final successful wait's UI observation for the returned page.
The next x86Sim tap still resolves a fresh element reference.

The iPhone started in 46.2 s, and Android in 58.8 s. The two initial
app checks took 244.7 s from the start of the benchmark, including
installations and a wait for Windows headroom. The first iOS increment
took 3.06 s. After Android startup, the first isolated iOS and Android
actions took **13.94 s** and **1.45 s**. The first timed sequential
round took 4.96 s and is included. Startup and the separate isolation
checks are excluded from the table. The full trial took 322 s.

### Memory and admission

This was an exploratory run. Windows started with 3,595 MiB available
at the first admission check. The test requested 1,536 MiB of scoped
file reclaim after iOS setup. The file counter fell from 1,438 to
163 MiB, then rose again. During the wait for Android, the operator
temporarily set the dedicated slice's memory.high to 1,824 MiB and
requested one WSL kernel memory compaction. The soft limit was restored
to its initial value during the first timed sequential round. These
interventions and desktop activity confound attribution. The benchmark
does not apply them automatically. No Linux cgroup OOM kill occurred.
Both guests stopped and the test volume was unmounted.

The launch checks used an experimental 768 MiB reserve, a 512 MiB
emergency threshold for three consecutive low RAM samples, and estimated
RAM/commit costs of 2,640/3,264 MiB for iOS and 1,536/2,048 MiB for
Android. The Android check admitted the AVD with 2,590 MiB available
and 3,320 MiB commit free. Both estimates for the second stage were
too low. Across 312 Windows samples the minimum available RAM was
**455 MiB**, and remaining commit capacity reached **175 MiB** during
Android startup. During the measured comparison the median available
RAM was 1,021 MiB. This misses the 1,536 MiB quality target.

The sample command now budgets 3,584 MiB RAM and 5,376 MiB commit for
the whole pair, above the observed drops of 3,140 and 5,133 MiB. It
then checks for 2,304 MiB RAM and 3,328 MiB commit beyond the reserve
before Android. With the default reserve, this would have deferred
the trial before the first boot. The emergency check now covers
commit as well as RAM. The revised estimates need independent
validation with the usual IDE and app.

### Windows follow-up with the experimental tap paths

The first follow-up used the API 35 instrumentation reader for touch
input, the single-tree x86Sim tap, one Android core and 1,280 MiB of
guest RAM. It also reclaimed less iOS file cache and overlapped an iOS
observation with Android installation. The first isolated iOS increment
took 1.70 s. The first 11 parallel batches had a combined median of
446 ms. **This trial failed.** After 22 timed increments per platform,
Android stopped returning an active accessibility root. The client
aborted without replaying the gesture. Windows reached 988 MiB available
and 1,759 MiB of remaining commit capacity. These partial results cannot
establish a speedup for the complete workload.

The reader now makes a settled read on a missing root and can recover
the active, focused application window on the default display. The next
Windows attempt requested two cores. The memory guard stopped setup as
available RAM fell to 297 MiB, before a timed comparison. Neither attempt
validated the 1,536 MiB reserve on the 16 GiB PC.

### Why measure memory pressure separately?

The [agent-sim benchmarks](https://github.com/Developing-Gamer/agent-sim/blob/main/docs/BENCHMARKS.md)
describe how screen scale and translation affect x86Sim on cloud
CPUs. The local profile already uses the fast display preset and
shared translations. The [Linux cgroup interface](https://docs.kernel.org/admin-guide/cgroup-v2.html)
distinguishes a reclaim request, a soft threshold and a hard limit.
[Microsoft's WSL discussion](https://devblogs.microsoft.com/commandline/memory-reclaim-in-the-windows-subsystem-for-linux-2/)
explains why the guest's free memory and its host footprint can diverge.

Following the [pressure-based approach described by Meta](https://engineering.fb.com/2022/06/20/data-infrastructure/transparent-memory-offloading-more-memory-at-a-fraction-of-the-cost-and-power/),
we compared full memory stall time in the dedicated slice during
startup and steady use. In the two-iPhone experiment below, the second
phone's startup through its first counter check accounted for about 7.6 s
of full stalls in trial 7, compared with about 0.47 s across the entire
30-minute endurance phase. Two other startups showed 8.9 and 9.3 s.
These are deltas from two-second samples of the Linux
[PSI](https://docs.kernel.org/accounting/psi.html) full counter. They
cannot identify a specific process or prove that paging caused a
particular slow tap.

## One versus two x86Sim phones

**Windows 11, 16 GiB, December 2026.** Two prepared profiles each passed
690 verified increments during a [30-minute test](#paired-endurance)
without Xcode. The lowest observed Windows reserve across that run was
1,595 MiB. Keep a single phone as the default and admit a second only
with measured headroom. See the [two-phone experiments](#two-interactive-phones-on-wsl-2)
for the launcher patch, storage and limits. The following baseline used
the phase 1 setup. A prepared iPhone 16 running
x86Sim 0.16.0 under WSL 2 completed 60 of 60 counter increments without
Xcode. The pooled median was 595 ms and the p95 was 803 ms, including
accessibility verification. One 15 s scrolling trial produced 3.47 FPS.
This required an experimental guest IOKit setting and a reduced job
list. All three baseline counter trials fell below the 1,536 MiB host
reserve with that phone alone.

Use an isolated x86Sim installation with its own data and cache directories.
The [0.16.0 release](https://github.com/x86sim/x86sim/releases/tag/v0.16.0)
includes its own input and app services. Version 0.13.2 reports missing
SimulatorHID on a clean installation without Xcode. Use a runtime you are
authorized to run. The scripts do not download a runtime or change the
registered Mobile Runner engine.

On Linux or inside WSL, set `MOBILE_X86SIM_BIN` to the absolute path of the
same executable as `x86sim` below. Start with two new dedicated profiles
and an installed iOS 27.2 runtime. Both profiles keep their data after stop.
Use disposable test data. These commands create the profiles once.

```bash
for id in mr-a mr-b; do
  x86sim device create --model 'iPhone 16' --ios 24B8117 "$id"
  x86sim gpu "$id" set cpu
  x86sim aot --device "$id" features preset lean
  x86sim --phone "$id" fidelity fast
done
x86sim aot --device mr-a update --workers 1 --json
x86sim aot --device mr-a status --json
```

In a separate Windows PowerShell, run
`./tests/windows_memory.ps1 -OutputPath artifacts/windows.csv` with an
existing destination directory and a fresh filename. Create an empty
`artifacts/windows.csv.stop` to finish early. It samples available physical
memory, remaining commit capacity and the WSL working set about once per
second. For an uninterrupted test on AC power, add `-KeepAwake` for the
duration of the sampler. It requests an awake system until exit without
keeping the display on or changing the power plan. Explicit sleep and
other suspensions can still invalidate a trial. Align with the Linux
events by `unix_ms`. WSL RAM is part of the
Windows total. Never add its working set to guest PSS.

```bash
export X86SIM_AOT_AUTOUPDATE=0 X86SIM_APP_AOT=0
python3 -B tests/benchmark_x86sim.py target/release/mobile-runner \
  artifacts/counter.ipa mr-a mr-b --rounds 20 --seconds 1800 \
  --windows-csv artifacts/windows.csv --min-windows-mib 1536 \
  --abort-windows-mib 512 --progress-seconds 60 \
  > artifacts/x86sim.jsonl
```

Time to the first label includes separate start, install, launch and wait
events. A warm-up on each active phone checks that only its own counter
advances. The counter keeps its value in memory. This checks independent
UI state and distinct container paths. It does not test data persistence
across reboots. The timed rounds send one matrix per phone together on one MCP
connection. Each latency includes exact label resolution, tap and verified
next label. The first unverified action ends the run without replay.
The second phone's incremental guest PSS is the difference of the median
totals for the two equal-length workloads. External GPU processes and the
Linux kernel are excluded. Compare against host memory and swap as well.
The optional endurance phase adds a two-second pause between rounds and
has separate statistics. A missing summary indicates an incomplete trial.
The minimum is over sampled values. Check the largest gap as well.
The optional memory floor checks the last five seconds before starting B
and every five paired counter rounds. It also stops the trial on stale
samples. Memory can drop between checks, especially during a long boot.
The optional emergency threshold checks for three consecutive low samples
while MCP is busy, including during startup. Missing or stale samples
also interrupt the trial. A pending action can still finish as the
runner drains its input. The final host window includes shutdown and
the check that the phones are off. Omit the Windows options on native
Linux. Progress events during endurance report cumulative timings.

If a phone stays in `starting`, record the boot separately. In another
terminal run `python3 -B tests/x86sim_metrics.py mr-a mr-b --samples 30`
while starting the test profiles from the x86Sim CLI. The sampler does
not start or stop devices. Stop the profiles you started when finished.
The output includes the device number, inode and basename of the AOT
and dyld files mapped by each SpringBoard. Matching files can share clean
pages. This check cannot quantify saved bytes. Comparing PSS during
different stages of startup is not a steady-state memory benchmark.

Pass `--demo-ipa PATH` for the Sauce Labs iOS demo (2.3.0, English) to add
a separate 15-second scrolling trial. It reports published simulator
frames divided by the full measurement window. Studio capture and network
transport are not included. Supply only the first phone to measure it alone.

For a separate Windows reference, use `python3 -B tests/benchmark_vphone.py
RUNNER_EXE COUNTER_IPA TEMPLATE` with absolute Windows paths to the IPA and
a powered-off blank vphone-windows template. This requires a guest supporting
accessibility and a runner that can boot a disposable copy. Compare only
successful trials using the same two-step assertion.
With Pillow installed, add `--visual-check` to check the native PNG for
`Count 0`, tap once and check for `Count 1` if the initial accessibility
lookup fails. This leaves the accessibility trial failed. It never
retries a tap or includes a screen check in the accessibility timings.
The `unverified` event includes `ax_code` when the guest reports an AX
element query error.

### Windows 11 measurements, December 2026

The host had 16 GiB RAM and six logical processors available. The
MobileRunner WSL 2 distribution had 7,762 MiB RAM. x86Sim 0.16.0 used
its own input and app services with iOS 27.2 (24B8117). The iPhone 16
profiles used CPU rendering, the lean preset and fast fidelity. The
Linux runner was built from `1d7fa40`. Windows was sampled about once a second.

| Trial | Observation window | Minimum available Windows RAM | Result |
| --- | ---: | ---: | --- |
| iPhone 16 via Mobile Runner | 241 s | 432 MiB | Interactive startup timed out after 240 s |
| iPhone 16 A, then B via the CLI | 159 s sampled | 558 MiB | Both stayed in startup |
| iPhone SE (3rd generation), standard jobs, short profile path | 151 s | 692 MiB | No home screen |
| Same SE profile with Metal disabled and IPC logging enabled | 106 s | 902 MiB | No home screen |
| iPhone 16 with x86Sim 0.13.3 and a fresh cache | 165 s | 323 MiB | Still starting with CPU activity |
| Fresh iPhone 16, diagnostic logging, watchdog and idle job eviction disabled | 605 s | 214 MiB | No home screen |

These are separate diagnostic runs with different initial memory and
cache states. The two SE trials disabled the boot watchdog. Neither
changing the profile path nor disabling Metal was sufficient. The
runtime's original canonical path was unchanged.

On the ten-minute trial, guest LLDB showed `backboardd` (registering HID)
and `lsd` (reading device properties) both waiting in the same IOKit
initialization path. The return address in `__IOMasterPort_block_invoke_2`
immediately followed the call to `io_server_version`. SpringBoard was
waiting in `_BKSDisplayServicesGetMainScreenInfo`. No display had been
created, and LaunchServices had not written a store. These observations
locate the wait without identifying why the call did not return.

#### IOKit diagnostic on the isolated 0.16.0 profile

The simulator has an alternate IOKit lookup selected by
`IOS_SIMULATOR_IOKITSIMD=1`. See Apple's
[IOMasterPort implementation](https://github.com/apple-oss-distributions/IOKitUser/blob/main/IOKitLib.c)
and the [x86Sim bootstrap environment](https://github.com/x86sim/x86sim/blob/v0.16.0/tools/launcher/core/src/mksimdevice.rs).
Setting `A64_ENV` on its own left `backboardd` at HID initialization.
The experimental runs also set the string value `1` for
`IOS_SIMULATOR_IOKITSIMD` in both `Bootstrap.Child` and `Bootstrap.Self`
of the freshly generated `data/var/run/launchd_bootstrap.plist` before
`launchd_sim` read it. The launcher regenerates this file at each boot.
For a reproducible source experiment on an isolated build of that tag,
insert the following immediately before `let child_env = sim.clone()` in
`tools/launcher/core/src/mksimdevice.rs` and rebuild the launcher.

```rust
sim.put("IOS_SIMULATOR_IOKITSIMD", "1".into());
```

Only the generated test profile was changed here. The source change above
was not built. This routing can change the hardware services visible to
apps and needs validation before use outside a diagnostic run.

With the guest setting, the display and HID services initialized repeatedly.
The first attempt stopped on low Windows memory. With a 2,200 MiB
device scope limit and 400% CPU quota, the simulator registered a touch
target, produced frames at 786 × 1704 and showed the Apple boot logo with
an advancing progress bar. The new `lsd` stack showed localization work.
Host sleep interrupted this run, invalidating continuous timing and memory
measurements. A boot animation does not demonstrate interactive readiness.

An uninterrupted rerun on that profile used CPU rendering, the standard
job set, a 400% CPU quota, and no boot watchdog or prefetch. The scope
memory limit changed from 2,200 to 2,432 MiB at 275 s, then to 2,816 MiB
at 677 s to relieve memory pressure. These are temporary limits on a
subset of the WSL processes. They are not measurements of RAM consumption.
LaunchServices built two stores (7.6 and 7.8 MiB). The Apple progress
bar advanced, but `home` was still false after 901 s. The CLI stopped the
phone. Over 911 s including cleanup, 874 Windows samples showed a low of
465 MiB available and a peak WSL working set of 3,204 MiB. The longest
sampling gap was 1.30 s. The largest sampled guest PSS was 1,879 MiB.
This changing configuration is diagnostic only.

On the next boot the same phone retained both stores. With the `lean`
feature preset, `jobs=slim`, CPU rendering and a fixed 2,500 MiB scope
limit, it reached `running`, `home=true`, `input=ready` and
`responsive=true` without Xcode. The first positive poll was at 173.6 s
and a screenshot completed at 174.1 s. The previous poll at 166.7 s
was negative. Mobile Runner attached in 1.11 s. Counter installation
failed because the slim job list omits `com.apple.installcoordinationd`.
The 179 s window included 172 host samples, with 574 MiB available at
the low point and 3,493 MiB peak WSL working set. Guest PSS peaked at
1,357 MiB. The retained stores and the job change both affect this run.

The next trial retained the same settings and included the install
coordinator. In 0.16.0 this can be done without rebuilding the job list
in the launcher. Set `jobs` to `std` in the test profile's `launcher.json`
and drop the difference between the standard and slim iOS job lists,
except for the coordinator. With `X86SIM_SOURCE` pointing to an upstream
Git checkout containing the exact tag, run this before starting the phone.

```bash
export X86SIM_MEM_MAX=2500M X86SIM_CPU_QUOTA=400%
export A64_BOOTWATCH=0 A64_PREFETCH=0 X86SIM_LAUNCHD_LOGIPC=1
export X86SIM_NODT='all,-com.apple.lsd,-com.apple.backboardd,-com.apple.SpringBoard'
export A64_ENV='IOS_SIMULATOR_IOKITSIMD=1 '
A64_DROP="$(
  git -C "$X86SIM_SOURCE" show v0.16.0:tools/launcher/core/src/boot/jobs.rs |
    python3 -c 'import re, sys
src = sys.stdin.read()
jobs = dict(re.findall(r"""const (UI|UI_SLIM): &str = "([^"]+)";""", src))
drop = set(jobs["UI"].split()) - set(jobs["UI_SLIM"].split())
drop.remove("com.apple.installcoordinationd")
print(" ".join(sorted(drop)))'
)" && export A64_DROP
```

Check for `com.apple.installcoordinationd.plist` under the profile's
`LaunchDaemons` after the launcher generates the job list. A first boot
can take longer than 240 s, the runner's startup deadline at the time.
Initialize the test profile separately and stop it before
measuring subsequent starts.

On the prepared profile, this selected 47 daemon plists, up from 46 with
`slim`. The first interactive poll was at 57.6 s. Mobile Runner attached
in 1.09 s, installed the counter in 18.20 s and launched it in 5.40 s.
It found `Count 0` after another 6.79 s. The faster boot may reflect
cached state. This is not a controlled comparison of job lists.

After one warm-up, all 20 increments passed, ending at `Count 21`.
The median tap-by-label to verified-next-label time was 654 ms, with a
nearest-rank p95 of 771 ms. During the 15.07 s counter phase the median
guest PSS was 1,325 MiB (four samples), aggregate Linux CPU utilization
was 21.4% and the lowest available Windows RAM was 597 MiB. Two diagnostic
screenshots were taken around this trial, one during the timed rounds.
The Sauce Labs demo installed and launched. Its accessibility tree
contained `Sauce Labs Backpack - Black`. The initial assertion omitted the
color, so that attempt produced no scrolling measurement.

#### Prepared phone results

The next two trials let Mobile Runner start the same powered-off phone.
Each run excluded one warm-up and checked the exact next counter label
after each tap. The table shows the counter phase only. PSS is the
median of four samples per run. Windows RAM is the sampled minimum.

| Start method | Verified | Median | p95 | Guest PSS | Available Windows RAM |
| --- | ---: | ---: | ---: | ---: | ---: |
| CLI, then attach | 20/20 | 654 ms | 771 ms | 1,325 MiB | 597 MiB |
| Runner, 61.28 s to start | 20/20 | 549 ms | 598 ms | 1,262 MiB | 1,111 MiB |
| Runner, 51.91 s to start | 20/20 | 668 ms | 831 ms | 1,326 MiB | 669 MiB |

On the first runner start, the Sauce Labs app launched but its accessibility
reader did not answer the initial request. The benchmark now retries only
that specific initial catalog read for up to 60 s. The last run installed
the demo in 8.07 s, launched it in 7.24 s, and found the first product in
7.08 s. The full 144 s run, including boot and cleanup, reached 399 MiB
available on Windows and a 3,732 MiB peak WSL working set.

The 15 s demo window included 25 alternating swipe commands and 52
published frames (3.47 FPS, peak 9 in one second). The meter reported
14.2 s between the first and last observed frames. The median gap was
199 ms, p90 575 ms, and the longest gap 1,276 ms. This measures the
x86Sim framebuffer with CPU rendering. It does not measure Studio, a
human viewer's input latency, or the number of visually distinct frames.

#### Memory sharing and vPhone reference

In all 22 overlapping samples, the two iPhone 16 profiles reported
`gpu_shared_by=2` and their SpringBoard processes mapped the same five
backing file inodes. The largest sampled sum of guest PSS was 1,854 MiB.
WSL still reported at least 5,454 MiB available in those samples, while
its Windows working set peaked at 6,001 MiB over the capture. These
counters have different scopes. Neither phone reached the home screen
in this earlier paired startup. The later single-phone measurements
fell below the host reserve, so a second interactive phone was not
admitted in phase 1.

The separate vphone-windows reference used the local Mobile Runner 0.2.0
Windows executable, a disposable iOS 27.0.1 copy, two vCPUs, 4 GiB guest
RAM and a 20 Hz display. No x86Sim profile or Android emulator was active.
The host was already busy, with about 2 GiB available at the first
sample. The 624 samples over 652 s reached a low of 174 MiB available
and 179 MiB of free commit capacity. The largest sampling gap was 1.94 s.

| vPhone operation | Elapsed |
| --- | ---: |
| Start the disposable VM | 6.84 s |
| Wait for guest readiness after start | 306.23 s |
| Install the device IPA | 20.52 s |
| Unlock and launch the app | 266.22 s |
| First UI label query | Failed with AX error -25215 |
| One coordinate tap to verified native PNG | 547 ms |

The 860 × 1864 screen changed from `Count 0` to `Count 1`. The 547 ms
includes the 94 ms tap call, capture and PNG verification. It is a single
observation. No accessibility rounds completed. The runner stopped the
copy and reported zero remaining sessions. Neither engine qualified for
the 30-minute paired app test. The results do not support a speed ranking.

### Two interactive phones on WSL 2

The [experimental launcher](setup/x86sim/README.md) was built from
v0.16.0 on this PC. Its boot generated the IOKit flag in sim.env and
both bootstrap dictionaries, with 47 daemon plists including the install
coordinator. The guest used the bundled HID and app bridge without
Xcode. All results below use prepared iPhone 16 profiles on iOS 27.2
24B8117. The runs used the original app inputs, the existing runtime
and unchanged system-wide KSM and Windows memory settings.

The Intel driver exposed through WSL reported Dozen Mesa 26.1.6,
Vulkan 1.2.354. The bundled mtlvk probe reported `usable:false` and
missing features including null descriptors, shaderInt8 and line
rasterization. The trials used CPU rendering with Metal enabled. The
helper reported two clients during the first paired startup. Since
16 December 2026, x86Sim [draws on such a GPU](#drawing-without-a-dedicated-gpu)
with its own build of this driver. It no longer needs line rasterization.
The build adds null descriptors, and the setup turns on the driver's
option for shaderInt8.

#### Storage

On an 8 GiB sparse XFS volume, x86Sim's native clone of the offline
template created two distinct UDIDs. After syncing the volume, used
space rose from 2,333,540,352 bytes to 2,342,264,832 and 2,351,087,616
bytes. That is **8.32 and 8.41 MiB** of additional storage before boot.
Each profile reported 1,373,237,248 bytes with du. The same 165,888-block
extent was marked shared in the template and both copies of a large
asset. An independent reflink write probe preserved its source. The
volume grew to 2,417,819,648 bytes after the first two-phone trial.
These are whole-volume deltas, including filesystem metadata. Growth
depends on the test data and subsequent writes.

The imported template had one temporary crash report referring to its
original location. We moved it out of the copy before cloning. The
follow-up path audits on both clones were clean. The app containers
were distinct. After the first 20 measured actions and warm-up, tapping
A yielded A=22 and B=0, then tapping B yielded A=22 and B=1. This
checks in-session isolation of the counters. Identity and persistence
across reboots require separate tests.

#### Host budget and measured counter throughput

Trials started with both devices off, with four CPU cores' worth of quota
per phone, one shared runtime and AOT cache, prefetch disabled and a
1,536 MiB Windows admission floor. An additional guard intercepted three
successive readings under 512 MiB. The runner waited for the exact
next counter label after each tap, with one concurrent request per
phone. The table excludes startup, installation, warm-up, isolation
checks and shutdown.

| Setup | Result |
| --- | --- |
| 2,500 MiB per phone, buffered loop | Both counters responded. The host reserve stopped the measured pair before round 1. The minimum over the trial was 496 MiB. |
| 1,800 MiB per phone, direct loop I/O | A booted and installed the app but SpringBoard failed to answer the first accessibility query. Minimum Windows RAM was 3,256 MiB. |
| 2,500 MiB per phone, 3,600 MiB x86sim.slice, direct I/O | Both counters responded. The host reserve again stopped the pair before round 1. Minimum Windows RAM was 558 MiB. |
| Same settings, with the benchmark and launcher also inside x86sim.slice | Both phones completed 20 measured paired rounds. |

In the fourth trial, start_ios took 37.17 s for A and 48.70 s for B.
The first trial took 117.50 and 120.08 s. Profile warmth and desktop
load varied. The differences cannot be attributed to one setting.

| Fourth trial | Verified | Median | p95 | Total median guest PSS | Lowest available Windows RAM |
| --- | ---: | ---: | ---: | ---: | ---: |
| A alone | 20/20 | 364 ms | 449 ms | 1,303 MiB | 2,234 MiB |
| A in the pair | 20/20 | 408 ms | 430 ms | 1,895 MiB combined | 1,880 MiB |
| B in the pair | 20/20 | 407 ms | 438 ms | included above | same window |

The paired run completed 40 verified increments in 11.63 s. The
single-phone run completed 20 in 9.10 s. The **592 MiB** difference
between median guest PSS values excludes the graphics helper, unassigned
file cache and WSL overhead. It is not a forecast for the next phone.
Both SpringBoards mapped three common AOT files and two common dyld
files by device and inode. Of 128 sampled offsets for each category,
six AOT offsets and zero dyld offsets were resident and file-backed in
both at that instant. This bounded sample cannot quantify physical
memory savings.

The fourth trial then passed 60 additional paired counter rounds in
about 158 seconds. The five-second admission check interrupted the next
round after Windows dropped below 1,536 MiB. The lowest observed value
was 1,133 MiB. Both devices stopped cleanly.

The fifth trial requested 768 MiB of file-cache reclaim from the dedicated
slice before timing the single phone and again before timing the pair.
The kernel's file counter fell by 752 MiB and 552 MiB in 202 ms and
251 ms respectively. The pair completed another 20 rounds per phone
in 11.45 s. Median verified latency was 401 ms on both phones, with p95
435 and 441 ms. Combined guest PSS reached a median of 1,817 MiB, up
580 MiB from the single-phone median. The Windows minimum during these
paired actions was 2,603 MiB. Available host memory also varies with
desktop activity, so this is not a controlled estimate of RAM recovered.

After these counters, opening the larger Sauce Labs demo hit the Linux
slice's 3,600 MiB limit. The kernel killed darlingserver at 09:15:43
local time. Windows still had at least 2,326 MiB available during the
trial. No frame rate was measured in this attempt. A Windows reserve
does not protect a guest constrained by a Linux memory limit.

#### Paired endurance

The sixth trial omitted the catalog. Both phones completed 165 additional
rounds before Windows entered standby. The sampler gap reached 71.8 s.
The benchmark rejected the interruption. The interrupted rounds are
excluded from the next trial.

The seventh trial used the same dedicated scope, shared 3,600 MiB limit,
2,500 MiB per phone, direct loop I/O and 768 MiB reclaim requests.
The Windows sampler requested an awake system. A and B started in
41.73 and 48.21 seconds respectively. All warm-up and isolation checks
passed. The benchmark sent the two increments in each paired round
together. Endurance included a two-second pause between rounds.

| Phase | Verified per phone | Median A / B | p95 A / B | Minimum available Windows RAM |
| --- | ---: | ---: | ---: | ---: |
| Single phone | 20 | 362 ms / — | 404 ms / — | 2,205 MiB |
| Concurrent without pauses | 20 | 416 / 418 ms | 479 / 476 ms | 1,825 MiB |
| Concurrent over 1,800.47 s | 690 | 429 / 428 ms | 543 / 544 ms | 1,814 MiB |

The immediate comparison used four PSS samples per phase. Combined
guest PSS rose from 1,199 to 1,860 MiB, a **661 MiB** increment. The
endurance median was 1,316 MiB across 137 complete samples out of 138.
Both counters advanced exactly once per request and finished at 732 and
711. No sampled Linux out-of-memory kill occurred. Both profiles were
confirmed off after shutdown. Across 1,908 Windows samples including
startup and cleanup, the largest interval was 1.93 s. Available RAM
bottomed out at 1,595 MiB, only 59 MiB above the admission floor, and
remaining commit capacity reached 1,570 MiB.

The earlier interruption and the small reserve make this evidence for
two lightweight test sessions on an otherwise available host. It does
not establish repeatable capacity for a pair of arbitrary apps, an
additional Android VM, or a particular interactive frame rate.

#### Larger app and graphics

The eighth trial raised the shared budget to 4,200 MiB with 2,800 MiB
per device. Both counters reached the isolation check, but Windows fell
to 620 MiB and the reserve blocked the paired measurement. Raising the
limit did not establish capacity for the catalog.

We then ran the same scenario on one phone at a time, terminating the
counter before starting the Sauce Labs app. The Linux kernel killed
darlingserver in the individual device scope during catalog startup
at both 2,500 and 3,200 MiB. Neither attempt produced a usable frame
count. These failures occurred with the CPU Vulkan driver and Metal
enabled. The phase 1 result of 3.47 FPS remains a single earlier
observation on a different profile.

A separate reflink clone with `"metal": "0"` in its launcher.json
reached the home screen and passed 20/20 counter rounds (454 ms median,
512 ms p95). Its graphics helper was absent. The catalog still caused a
device-scope out-of-memory kill at 2,750 MiB. Turning off Metal alone
did not resolve this failure. All four test profiles were off at the
end of the experiments.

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

If Android leaves too little memory for WebDriverAgent to launch, set `IOS_TEST_FIRST=1` for this test. It keeps the prepared simulator running and opens the Xcode session before starting the read-only Android instance. The Intel CI job first installs and verifies the APK in a disposable Quick Boot template. With `IOS_TEST_ANDROID_PREINSTALLED=1`, the test launches the iOS app before restoring the Android copy with two vCPUs and a single software-rendering worker. It then launches the Android app and requires both sessions to run the same `Count 0` check, single tap and `Count 1` check together in one `run_matrix`.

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
| `MOBILE_MCP_WORKERS` | 16 | Set 1–32 per stdio client. This is the number of devices one client can act on at the same moment. Calls on one device always run in order. At most four calls install or start an app at a time, because apps that start together compete for the CPU. Lower it on a host that stalls when many Android guests are read at once. A single `run_matrix` accepts up to 64 targets and at most eight parallel tests. |
| `MOBILE_X86SIM_BOOT_TIMEOUT_SECS` | 900 | Allow 1–1800 seconds for an x86Sim phone to become interactive. A first boot takes several minutes when the CPU draws. If x86Sim reports a boot without progress, the wait ends early. The benchmark includes additional time for the runner to finish and close its session. |
| `MOBILE_ANDROID_BOOT_PARALLELISM` | 2 | Set 1 on hosts with large memory or CPU spikes at boot. This limits concurrent boots, not running guests. Studio runs at most eight boot workers and queues eight more starts. |
| `MOBILE_ANDROID_CORES`, `MOBILE_ANDROID_RAM_MB` | 2, 1024 | Increase RAM if the guest repeatedly restarts services or fails to draw. More vCPUs can increase host contention. |
| `MOBILE_ANDROID_GPU` | `auto` | Try `host` with a supported GPU, or `swiftshader` for software rendering. |
| `MOBILE_ANDROID_ACCEL` | SDK default | Set `on` to require acceleration. Explicit `off` requests slow software translation on compatible SDK images. It does not enable KVM. |
| `MOBILE_ANDROID_BOOT_TIMEOUT_SECS` | 180, or 480 with `off` | Override the per-guest startup deadline with 1–1800 seconds. A batch may take several waves. |
| `MOBILE_ANDROID_LCD_SCALE` | unset | Try `0.75` or `0.5` on SDKs supporting experimental `-lcd-scaling-factor`. Changes the guest screen, density and screenshot coordinates. Check the returned screen size before replaying pixel-based tests. |
| `MOBILE_ANDROID_QUICKBOOT` | 0 | Set 1 to let a writable template save a Quick Boot snapshot on clean stop. Then start read-only workers with the same settings. The SDK decides whether an existing snapshot is compatible. |
| `MOBILE_ANDROID_CONSOLE` | enabled | Set 0 to use shell input and captures. Owned local emulators can reuse one authenticated console connection. A lost acknowledgement never triggers a replay of a gesture. |
| `MOBILE_IDLE_PAUSE_SECS` | 20 | Set 0 for background tests that must keep running. Pausing saves CPU but retains guest memory. A live group follows its own `farm.idle_pause_secs`. |

The stock Android UI reader uses one ADB shell command per dump. The optional [instrumentation reader](docs/GUIDE.md#speed-up-ui-reads-on-disposable-android-emulators) reuses a connection. By default `wait_for` pauses between two reads for an eighth of the time already waited, at least 40 ms and at least as long as the last read took. The first pauses are at most 100, 200 and 400 ms, later ones at most 500 ms. For short-lived labels, specify `poll_ms` (50–5000). A running UI dump may outlast the wait deadline. Prefer a screenshot for a quick visual check on slow guests.

Studio limits background previews to two at a time per tab, prioritizes input and skips hidden cards. After that, the devices that an agent has just used and all the others take turns. Live mode keeps only the focused device awake, or the sole visible device when just one is on screen. Use **Keep awake** on another device when its app must continue running in the background.

Compatible Android instrumentation readers resize previews in the guest and compare a pixel hash. Compatible x86Sim launchers accept the requested width and compare the previous frame sequence. Both can skip sending an unchanged image and fall back to ordinary capture if the extension is unavailable. The server scales raw QMP previews to the visible card. Studio uses native dimensions for gestures, and explicit MCP screenshots always use the full guest frame.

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

To test independent MCP clients sharing one Studio, run the following after building the counter. Substitute the name of a stopped test AVD for `MobileRunner`. Each client starts a disposable guest. Studio discovers the sessions and validates the matrix before running it. The first client taps once and waits for confirmation. Each client then checks its own counter, takes a screenshot and stops its guest. The Linux memory samples cover Studio and its descendants.

```bash
python3 -B tests/shared_studio.py target/release/mobile-runner MobileRunner
```

The default is three guests. Append `2` to the command to run two clients on a smaller host. Inspect `artifacts/counter-a.png` for `Count 1` and `counter-b.png` for `Count 0`. With three guests, `counter-c.png` should also show `Count 0`.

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
