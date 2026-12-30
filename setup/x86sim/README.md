# Mobile Runner and the x86Sim fork

Use the [mobile-runner branch](https://github.com/nassim-arifette/x86sim/tree/mobile-runner) for the launcher, `libarm64jit` and `mtlvk` changes. The fork follows upstream on its own `main` branch. See the [integration guide](../../docs/GUIDE.md#use-the-optimized-x86sim-fork) to register an existing build on Linux or WSL2. The CLI negotiates the available operations with each launcher.

## Optional iOS service routing for 0.21.0, 0.22 and 0.23.0

Keep the standard launcher for comparison. On some WSL 2 hosts the iOS
simulator can hang while looking up an IOKit service. A phone may reach
its home screen while an app launched from it remains blank. The
[diagnostic notes](../../PERFORMANCE.md#iokit-diagnostic-on-the-isolated-0160-profile)
describe one confirmed case. A blank screen alone does not establish
the cause.

The 0.21.0, 0.22.0 and 0.23.0 patches carry over the
[fork's iOS service routing](https://github.com/nassim-arifette/x86sim/commit/523c4171ea3b6d4892b991fe499774701d59134f).
It sets `IOS_SIMULATOR_IOKITSIMD=1` in the boot environment before
x86Sim derives the launchd and app environments. This changes which
hardware services guest applications see. The switch is off by default
and only applies to iOS. The full fork, JIT, graphics helper and memory
policies have separate release schedules.

The 0.23.0 patch also includes two fixes that x86Sim merged on
29 December 2026, after the release:

- [Two `phones_list` options](https://github.com/x86sim/x86sim/commit/8feb4faf54b71cd17ee6a2ab72499a3c31894a36).
  `cpu: false` answers at once instead of measuring CPU for a second.
  `phone` reads a single device. Mobile Runner uses both when the
  launcher's tool list shows them, which [shortens each start](../../PERFORMANCE.md#starting-a-group-without-the-cpu-sample).
  With x86Sim's own version, a list of every device can fail once after
  another program stopped or took over one of them. This patch avoids that,
  and Mobile Runner repeats such a list on other launchers.
- [A pause no longer counts as idle time](https://github.com/x86sim/x86sim/commit/58c14655ea0547a6aedefebfc6641ac2853a4ff2).
  Background services survive it, also with the density preset below.

x86Sim merged its own version of two other parts of this patch that day:
[zram under the name WSL gives it](https://github.com/x86sim/x86sim/commit/8a3ecdac344e6105724e8f4f12de29dd83b396fc)
and [one cache check for phones started together](https://github.com/x86sim/x86sim/commit/75c21a23999852cc321c9dfe8d0ff0d2889bbf3d).
A patch for a later release can leave all four out.

With `X86SIM_MOBILE_RUNNER=1`, the 0.23.0 patch also carries over the
fork's 30 Hz limit for a phone that the CPU draws. The usual limit is
60 Hz. An explicit `SIMFB_HZ` and the 24 Hz of the density preset win.
A phone drawn on a GPU keeps its rate.

Use a separate test catalog without accounts or personal data. Build
on Linux as a regular user with Rust, a C/C++ toolchain, CMake, Make,
GNU tar and patch. The script checks the source archive and AppRun
digests, builds with locked dependencies and stages a launcher in a new
directory. Keep the original extracted AppImage in place. The staging
script links its installed firmware tools and guest helpers beside the
new executable. The launcher checks those paths before it offers
firmware. A release without the helpers keeps its original restrictions.
Run `firmware list --json` on both launchers to compare the offered IDs
without downloading anything. The following example assumes you have
installed 0.23.0 with Mobile Runner. The reviewed 0.22.0 and 0.22.1
sources share one patch and 0.23.0 has its own. Each release has a
different source digest and translation cache.

```bash
ref=6f5f799262bb87d4187921adf78808625ace73f8
work=$(mktemp -d "$HOME/x86sim-test.XXXXXX")
curl -fL "https://codeload.github.com/x86sim/x86sim/tar.gz/$ref" -o "$work/source.tgz"
bash setup/x86sim/build.sh "$work/source.tgz" \
  "$HOME/.local/lib/x86sim/0.23.0" "$work/build"
export MOBILE_X86SIM_BIN="$work/build/launcher/x86sim"
export X86SIM_DATA="$work/data" X86SIM_CACHE="$work/cache"
export X86SIM_MOBILE_RUNNER=1
"$MOBILE_X86SIM_BIN" --version
mobile-runner list-x86sim
```

On Windows, set the Linux data and cache paths inside the WSL wrapper
and pass that wrapper's absolute Linux path as `MOBILE_X86SIM_BIN`.
Set `X86SIM_MOBILE_RUNNER=1` in the process that starts Mobile Runner.
To compare with standard routing, stop the test phone, use
`X86SIM_MOBILE_RUNNER=0` and start it again. Changing this variable
does not change a running guest. If the CPU draws, set the same
`SIMFB_HZ` for both runs. Otherwise the first one also draws fewer images.

## The GPU driver for WSL 2

`mobile-runner setup x86sim --gpu` runs [gpu.sh](gpu.sh). See
[what it does](../../docs/GUIDE.md#draw-on-the-gpu). To use the driver
with a launcher that you start yourself, run the script inside Linux and
paste the `export` line that it prints. To build without a network, add a
folder with `mesa.tar.gz`, `directx-headers.tar.gz` and `meson.tar.gz`.

```bash
bash setup/x86sim/gpu.sh "$MOBILE_X86SIM_BIN"
```

The script pins all three archives by SHA-256. x86Sim keeps the driver on
the `x86sim` branch of [its Mesa repository](https://github.com/x86sim/mesa)
and does not ship it yet. After an x86Sim update, run
`mobile-runner x86sim gpu floor`. It lists what the pinned driver lacks for
the new release, if anything.

## A density preset for small foreground apps

For a dedicated simulator group using 0.22.0, 0.22.1 or 0.23.0, start a new
Mobile Runner process with the following options. Start with one phone and an empty
test account. The same variables can be set on the Windows process
that starts Studio. The runner passes the preset into WSL.

```bash
export MOBILE_X86SIM_LOW_RAM=1 MOBILE_X86SIM_DENSITY=1
export MOBILE_X86SIM_SHARED_MCP=1
mobile-runner studio
```

The [low-memory launcher](../../src/linux_engine/low_ram.sh) applies
these settings only to new low-memory sessions. It requests a 24 Hz
display, shorter idle lifetimes for background apps and services, more
frequent release of cold file pages and sharing of prepared translations.
It turns off live translation recording and large translation pages,
reduces system logging, limits assistantd to dictation and excludes
`com.apple.corespeechd` and `com.apple.campo`. Existing Linux overrides,
including an explicitly empty `A64_DROP`, take precedence.

These choices can change background execution, speech features,
diagnostics and animation timing. Keep the preset off for fidelity
tests, translation training and comparisons with a standard simulator.
Set `MOBILE_X86SIM_DENSITY=0` or unset it before restarting Mobile Runner
to go back to the normal low-memory settings. The preset leaves device
models, data, host limits, admission estimates and cache maintenance
unchanged. You can configure a shared memory limit and maintenance
separately. See the [measured group sizes](../../PERFORMANCE.md).

The official launchers up to 0.23.0 count a pause as idle time. With the
preset, quiet background services stop right after a phone resumes from a
pause of a minute or more. They start again on demand. The staged 0.23.0
launcher has x86Sim's fix. On an official launcher, choose **Stay awake**
for a live group in Studio, or omit `farm.idle_pause_secs`, if this matters
for your test. For single phones, set `MOBILE_IDLE_PAUSE_SECS=0`.

## A shared limit for a test group

On a Linux host or WSL 2 distribution with a working user systemd
manager and cgroup v2 memory controller, point Mobile Runner at a new
wrapper for a **dedicated** test launcher. Call `pool.sh` from the
wrapper, before changing `XDG_RUNTIME_DIR` or the session bus address.
The three limits are the pressure threshold, hard limit and maximum
swap charge, all in MiB. The following example illustrates the units.
Choose limits for your host and app.

```bash
#!/usr/bin/env bash
set -eu
exec bash /path/to/setup/x86sim/pool.sh 2048 2304 2560 /path/to/test-launcher "$@"
```

Set `MOBILE_X86SIM_LOW_RAM=1` and `MOBILE_X86SIM_SHARED_MCP=1` in the
process starting Mobile Runner. A compatible MCP worker and its children
then share one budget across profiles using that worker. Each separate
worker gets its own limit, including workers opened by other Studio
processes. Inventory and normal sessions bypass the wrapper's limits.
Set `MOBILE_X86SIM_POOL_CORES` in the Linux wrapper to also limit the
group to a whole number of CPUs. Session limits do not include the WSL
kernel or other programs. A high amount of swap can delay input.
Exceeding a hard memory limit can kill a process used by several phones.

For a live group, measure the host memory cost of the first profile and
the increment for additional profiles under the same workload. Configure
the [group memory estimates](../../PERFORMANCE.md) on the host. A smaller
estimate only changes admission. Verify sharing and responsiveness again
after installing the apps. Avoid accounts and sensitive data in templates.

## Run cache maintenance between groups

The staged 0.22.0, 0.22.1 and 0.23.0 launchers have a separate option
for a prepared group.
First check the shared system image with `xsim aot --device mr-template
status --json` using your template name and the same cache as the group.
Keep automatic upkeep for new runtimes or while collecting training data.

For repeated tests using an existing image, export all three variables
to the launcher before starting the group.

```bash
export X86SIM_AOT_AUTOUPDATE=0 X86SIM_APP_AOT=0
export X86SIM_MOBILE_RUNNER_DEFER_UPKEEP=1
```

With those settings the staged launcher looks for the simulator image
matching the runtime UUID, the installed translator, the host CPU and
the placement table. It checks the A64JC06 header, the section lengths
and the file size before skipping the maintenance worker. An image from
another runtime, an earlier translator, a truncated file or an unreadable
translator leaves the usual worker enabled. The check does not delete or
rewrite cache files.

This avoids repeated scans of one cache by idle phones. It also skips
the worker's resident-program inventory, cleanup and status check.
A partial training set can still be usable. Run a full status check for
coverage and stale chunks after a runtime or launcher change.

To resume normal housekeeping on the next boot, unset
`X86SIM_MOBILE_RUNNER_DEFER_UPKEEP`. To run maintenance manually, stop all
test devices sharing that cache, then run `xsim aot --device mr-template
maintain` and check status again. A maintenance pass can change the
image, so keep it outside timed comparisons.

### Rebuild the image after an engine upgrade

A translator only uses an image of its own code generation version.
Release 0.22.1 uses [`0x5e`](https://github.com/x86sim/x86sim/pull/1010)
and 0.23.0 [uses `0x60`](https://github.com/x86sim/x86sim/blob/v0.23.0/linux/arm64jit/jitcache.cpp#L163).
Without a matching image, programs translate system code live or load
their own private cache, so no phone shares it with another. In [one trial](../../PERFORMANCE.md#two-interactive-iphones-with-and-without-a-trained-system-image)
that doubled both the start time and the memory of two phones.

With `X86SIM_AOT_AUTOUPDATE=0` **no boot rebuilds the image**. After an
upgrade, stop the group and rebuild it once.

```bash
mobile-runner x86sim aot --device mr-template update --json
mobile-runner x86sim aot --device mr-template status --json
```

With `--device`, both commands use the default cache of that runtime and
ignore `X86SIM_A64_JITCACHE_DIR`. If the group has its own cache, name its
directory in both commands with `--jc`, for example `mobile-runner x86sim
aot --jc "$jc" --device mr-template update --json`.

Use `--workers 1` with `update` on a small host. Start the group once the
status reports both `image_present` and `image_current`. If you leave
automatic updates on, a phone that stays idle rebuilds the image in the
background, 90 seconds after its start at the earliest. A program looks
for the image only when it starts, so restart the phones that were open
before the image was ready.

An update removes the images of other releases, except one a running
phone still needs. To keep two releases ready, give each its own cache.
Both can use the same installed runtime.

### Checking a custom translation cache

The regular device catalog needs no translation scan. Request one
explicitly with `list_x86sim.cache_for` or the CLI. The staged 0.22.0,
0.22.1 and 0.23.0 launchers resolve the cache for each selected profile
using its boot configuration. This matters when a dedicated launcher
sets `X86SIM_A64_JITCACHE_DIR` in the file selected by `X86SIM_CONFIG`.
An override supplied only in the calling terminal can be dropped
before the guest starts. Keep a separate cache per runtime build.

Verify the image on an offline test profile with the same configuration.
For example, set `jc` to the prepared directory for that profile.

```bash
"$MOBILE_X86SIM_BIN" aot --jc "$jc" --device "QA 1" status --json
mobile-runner list-x86sim --live --cache-for "QA 1" --cache-for "QA 2"
```

Compare `image_mb` with `code_mib`. With a partial image some chunks
may be missing. A group can have matching code even when none of the
profiles has full coverage. A stock launcher can report the default
runtime directory instead of the configured one. Recheck the selected
files before concluding that the image is absent.

### Check apparent memory failures in Home Screen web apps

On 0.22.0, if creating one 64 KiB WebAssembly memory page fails in a
Home Screen web app, run the same page in Safari and check the host's
available memory and the group's `memory.events` counters. A successful
Safari allocation with no sign of pressure can indicate a
[known guest limit issue](https://github.com/x86sim/x86sim/issues/1012).
[Version 0.22.1](https://github.com/x86sim/x86sim/releases/tag/v0.22.1)
and later include the [guest limit fix](https://github.com/x86sim/x86sim/pull/1017).
Recheck the page with one of these releases before using that error to size a device group.

## Keep one phone pausable within a shared budget

The optional 0.22.0, 0.22.1 and 0.23.0 builds can place the MCP worker,
helper and individual device scopes under the same user slice,
`mobilerunner022.slice`. A pause then freezes one phone at a time. This
mode requires user systemd, cgroup v2, the memory and swap controllers,
and a staged **0.22.0**, **0.22.1** or **0.23.0** launcher.
Keep `pool.sh` and `slice.sh` together. In a separate Linux wrapper,
configure the isolated catalog, then run the following command.

```bash
export MOBILE_X86SIM_POOL_CORES=4
exec bash /path/to/setup/x86sim/pool.sh --scopes 1792 2064 4608 \
  /path/to/build/launcher/x86sim "$@"
```

All launches through this wrapper share one budget per Linux user.
Start with a higher limit for larger apps. A new worker can join an
active group only with matching caps. Stop the group before changing
its limits. Omit `MOBILE_X86SIM_POOL_CORES` for no CPU quota. Keep
`X86SIM_IO_MAX` nonzero so x86Sim creates the device scopes. A per-device
limit can only reduce the memory available to that device.

From [x86Sim 0.22.0](https://github.com/x86sim/x86sim/releases/tag/v0.22.0),
a phone that remains paused for a minute can move inactive pages to
compressed RAM. This requires zram-only swap, a kernel supporting
`memory.reclaim` with a swappiness argument, swap permission on the phone
and enough free swap. The first screen after resuming can take longer.
The wrapper recognizes the short `/zram0` path that WSL can report,
checking the device type, zram metadata and size before accepting it.
Keep disk swap out of this experiment. Nothing here creates a swap
device or changes global kernel settings.

Use `pause_device` and `resume_device` on a pinned session. Verify an
action after resuming. Paused devices do not count as active capacity.
To keep pages in place, set `X86SIM_PAUSED_SWAP=off` for that launcher.
Memory pressure can still cause normal kernel paging.

## Pause the idle phones of a group

In Studio, a live group pauses each phone after 20 seconds without an
action. **When idle** in the group settings changes the delay or keeps the
group awake. Agents set `farm.idle_pause_secs` in `run_matrix`. The next
action on a phone resumes it.

A paused phone uses no CPU. [Upstream measured](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/LIMITS.md)
about 0.11 core for an idle one. Its apps, timers, chats and notifications
stand still. When it resumes, its clock jumps forward and timers that came
due fire at once. Check **Keep awake** on the card of any phone that must
stay reachable.

Three conditions apply.

- x86Sim can only pause a phone that has its own systemd scope. This needs
  a working user systemd manager and a nonzero `X86SIM_IO_MAX`. Phones that
  share the single scope of `pool.sh` cannot pause, so add `--scopes`. When
  x86Sim refuses, the phones stay awake, Studio says why, and `sessions`
  returns the reason in `idle_pause_error`.
- To get memory back as well, meet the conditions under
  [Linux / WSL2 host memory tuning](#linux--wsl2-host-memory-tuning-zram--ksm--wslconfig).
  x86Sim then compresses the pages of a phone that has been paused for a
  minute. Upstream got about 1.2 GB back per phone. The first screen after
  a resume then took 0.25 to 0.4 seconds instead of 0.12 on a quiet laptop,
  0.4 to 1 second on a busy host, and once 5.9 seconds.
- The runner still counts the full estimate of every paused phone before it
  starts another one, because all of them can wake at once.

A paused phone gets no calls, so x86Sim regards it as unused after 30
minutes. When the host is full, the x86Sim hub or another client can then
stop it to make room. A start from Mobile Runner never does. To exempt a
phone, run `mobile-runner x86sim limits keep ID` after each start, with the
`id` that `mobile-runner list-x86sim` shows.

## Legacy launcher patch

For existing **v0.16.0** AppImage extractions, this directory also keeps a
small, opt-in launcher patch for
[x86Sim v0.16.0](https://github.com/x86sim/x86sim/tree/f525451054182d29b573a6550c46b64b36e8b128).
The regular Mobile Runner installer, the original AppRun, and the guest
runtime stay unchanged. Use dedicated, disposable test profiles. Each
clone inherits the template's accounts, files and secrets. Separate data
directories under one Linux user do not provide tenant isolation.

## Test an upgrade without a simulator runtime

Run the offline rejection and staging checks from the repository root.
With a release archive and the Linux runner, the same test also checks
the embedded installer, offline reuse, build inspection and the empty
device catalog through both the CLI and MCP. The test uses a temporary
home and reads the expected version from the pinned installer.

```bash
bash tests/setup_x86sim.sh
bash tests/setup_x86sim.sh --runner target/release/mobile-runner /path/to/release.AppImage
```

Replace the archive path with `--download` to run the CI variant.

## Build on Linux

Use the extracted 0.16.0 release and its original AppRun. Install a recent
Rust toolchain, a C/C++ toolchain, CMake, Make, GNU tar, patch and standard
Linux utilities. The build downloads locked Cargo dependencies unless
they are cached. Run as the normal user. Use a new directory on a Linux
filesystem for the build and keep the extracted release in place.

```bash
commit=f525451054182d29b573a6550c46b64b36e8b128
curl -fL "https://codeload.github.com/x86sim/x86sim/tar.gz/$commit" -o "$HOME/x86sim-src.tgz"
bash setup/x86sim/build.sh "$HOME/x86sim-src.tgz" "$HOME/squashfs-root" "$HOME/mr-build"
export MOBILE_X86SIM_BIN="$HOME/mr-build/launcher/x86sim"
export X86SIM_DATA="$HOME/.mrdata" X86SIM_CACHE="$HOME/.mrcache"
"$MOBILE_X86SIM_BIN" --version
```

The script checks the source archive and AppRun hashes, builds only the
launcher with optimization level 2 and 32 codegen units, and stages its
own copy of AppRun. Its dispatch points at the
new binary. The original host services and Darwin components still come
from the extracted release. Keep the upstream license and notices with
any redistributed build and review its source distribution requirements.

## Prepare one template

Use an authorized iOS simulator runtime in the dedicated data directory.
Keep the data and cache paths short. Set the following in the shell that
will start the launcher and Mobile Runner. **Export** the variables to
all child processes. Do not write unexported assignments to x86sim.env.

```bash
export X86SIM_MOBILE_RUNNER=1 X86SIM_HID=own
export X86SIM_MEM_MAX=2500M X86SIM_CPU_QUOTA=400% A64_PREFETCH=0
export X86SIM_APP_AOT=0 X86SIM_AOT_AUTOUPDATE=0
xsim() { "$MOBILE_X86SIM_BIN" "$@"; }
xsim device create --model 'iPhone 16' --ios 24B8117 mr-template
xsim gpu mr-template set cpu
xsim aot --device mr-template features preset lean
xsim --phone mr-template fidelity fast
xsim aot --device mr-template update --workers 1 --json
xsim aot --device mr-template status --json
```

This template and its copies draw on the CPU. If x86Sim can use a GPU,
including one built into the processor, set it to `auto` instead of `cpu`.

The following settings describe the **full mobile-runner fork**. The
separate 0.21.0, 0.22.0 and 0.23.0 launcher patches above apply only the
changes listed in their sections. On the full fork, `X86SIM_MOBILE_RUNNER=1`
selects these defaults for constrained hosts. You can override them in
the environment while keeping the shared AOT image.

- Sets `IOS_SIMULATOR_IOKITSIMD=1` in `sim.env`, `Bootstrap.Self` and
  `Bootstrap.Child` at generation time, selects the slim iOS job list plus
  `com.apple.installcoordinationd`, and runs `assistantd` in `dictation` mode
  (dropping `corespeechd` and `campo`).
- Opts every phone boot (and its shared `mtlvk` helper) into Linux KSM via
  `prctl(PR_SET_MEMORY_MERGE, 1)` unless `X86SIM_KSM=0`.
- Fixes `glibc.malloc.mmap_threshold=262144` and `trim_threshold=262144` in
  `GLIBC_TUNABLES` across all guest processes so glibc does not raise its
  dynamic threshold to 32 MiB and leave holed arenas after JIT bursts.
- Sets runtime-only translator defaults (`X86SIM_OS_LOG=off`,
  `X86SIM_A64_INTERP=4`, `X86SIM_A64_FILETRIM=8`, `X86SIM_A64_FILETRIM_SETTLE=24`,
  `X86SIM_A64_AOT_HUGE=0`) and shorter Jetsam idle timers (`IDLE=15`,
  `IDLE_HOT=90`, `DIRTY_IDLE=45`, `UISVC=20`, `APP=20`, `LAST=30`).
- Auto-discovers a local WSL2 Mesa Dozen ICD under
  `$XDG_DATA_HOME/x86sim/dozen/share/vulkan/icd.d/dzn_icd.x86_64.json` when
  `/dev/dxg` exists (`X86SIM_DOZEN=0` disables), bounds Mesa Lavapipe with
  `LP_NUM_THREADS=2`, `MTLVK_ARENA_MAX=2`, `MTLVK_FILETRIM=4`, and
  `X86SIM_MTLVK_MEM_HIGH=1G`, and sets `SIMFB_HZ=30` whenever the active helper
  renders on CPU Vulkan.
- Supports cgroup v2 soft limits (`X86SIM_MEM_HIGH` auto-sized to ~60% of host
  RAM clamped to 2.5–6 GiB when unset, `X86SIM_TOTAL_MEM_HIGH`), caps background
  AOT updates to 1 worker on <= 16 GiB hosts (`X86SIM_AOT_WORKERS`), recognizes
  both `/dev/zramN` and WSL2 `/zramN` in `/proc/swaps` for
  `X86SIM_DEVICE_SWAP=auto`, trims one-time boot file cache upon reaching Home
  (`X86SIM_POST_BOOT_RECLAIM=0` disables), and runs adaptive file + zram
  `memory.reclaim` on `sim_pause` (including shared `x86sim-mtlvk*.scope`
  helpers when all active phone scopes are paused).
- Advertises `experimental.mobileRunnerExactTap` on MCP so Mobile Runner can
  resolve and tap an exact visible label or identifier on one fresh AX tree
  (40 ms hold, no scrolling, OCR or retries).

Use the same runtime, feature set and shared cache for both test phones.
Stop the phones and unset `X86SIM_MOBILE_RUNNER` to restore normal launcher
behavior on the next boot. Return `MOBILE_X86SIM_BIN` to the stock path
to bypass this build entirely.

## Linux / WSL2 host memory tuning (zram + KSM + `.wslconfig`)

The stock WSL2 kernel ships with `CONFIG_KSM=y` (including `use_zero_pages`,
`smart_scan`, and the Linux 6.7+ `scan-time` KSM advisor) and the `zram` module,
but neither is active by default and WSL2 mounts a 2 GiB disk swap (`/dev/sdc`).
Inspect or apply compressed in-RAM swap (75% of RAM by default), KSM advisor +
zero-page merging, and zram-tuned VM watermarks with:

```bash
bash setup/x86sim/memory-tune.sh status
sudo bash setup/x86sim/memory-tune.sh apply
# Optional manual KSM scan rates on older kernels without advisor_mode:
sudo bash setup/x86sim/memory-tune.sh ksm-idle
# Print a recommended Windows %USERPROFILE%\.wslconfig (autoMemoryReclaim=gradual):
bash setup/x86sim/memory-tune.sh wslconfig
```

A paused phone gives memory back only on Linux 6.11 or newer, and only
while **every** active swap is zram. Check `uname -r`. WSL's own disk swap
counts too: run `apply --zram-only` to turn it off until the next WSL start,
or set `swap=0` as in the printed `.wslconfig`. Do this before you start the
phones, since x86Sim decides at each start whether that phone may swap. It
also keeps half of the swap free, so size zram for the whole group.
`ZRAM_PERCENT` sets its share of RAM, 75 by default, when the script creates
the device.

Some WSL kernels list the device as `/zram0`. Official launchers up to
0.23.0 take that for a disk. The staged launcher recognizes it when it runs
through `pool.sh --scopes`.

`apply` also starts the KSM scanner. To keep the pages of different phones
apart, run `echo 0 | sudo tee /sys/kernel/mm/ksm/run` before you start them.

Several phones also need more inotify instances than Linux allows one user
by default (128). [Upstream measured](https://github.com/x86sim/x86sim/blob/v0.23.0/docs/reference/LIMITS.md)
70 per phone during a boot and about 40 afterwards. Past the limit, apps and
services stop noticing file changes. 1,024 instances cover about 25 running
phones. For a larger group, choose a higher value:

```bash
echo fs.inotify.max_user_instances=4096 | sudo tee /etc/sysctl.d/60-x86sim.conf
sudo sysctl --system
```

Initialize the template once, check home and input readiness, and stop
it. A first boot can take longer than Mobile Runner's startup timeout.
The benchmark used a template already initialized in the phase 1 tests.
Fresh provisioning with this fork is a separate test.

## Clone the data

Use a private filesystem with reflink support, for example XFS with
reflink enabled, mounted **before** setting up the data directory. Keep
the runtime and shared AOT image outside a small profile volume. The
Linux and Windows filesystems can account for allocated space differently.
On a loop device, direct I/O can avoid caching the same volume at both
layers. Check the actual loop setting in the kernel. A WSL shutdown
unmounts temporary volumes. Verify the mount before every use.

```bash
python3 -B tests/x86sim_clone.py mr-template mr-a mr-b
```

The helper checks the offline inventory and tests a mandatory reflink
copy and an independent write. It asks x86Sim to clone each profile,
checks the UDIDs, and runs its path rewrite again because the upstream
clone can ignore rewrite errors. On failure it leaves the new profile
for inspection. Check any remaining paths before first boot. The rewrite
can invalidate LaunchServices caches, so allow for a cold start.

The helper reports the change in used bytes across the **whole volume**
and the per-tree allocation from du. Run it on an otherwise idle volume.
The upstream clone uses automatic reflinks, so also check representative
large files with `filefrag -ve` for matching physical extents marked
`shared`. A successful probe alone only tests the filesystem capability.

## Benchmark

Follow the [Windows sampler and counter procedure](../../PERFORMANCE.md).
On a dedicated WSL distribution with systemd, a shared limit can cover
both phones and their graphics helper. This limit affects every x86Sim
scope of the current Linux user. Run only these test devices. To put the
benchmark and its launcher processes under the same limit, use a transient
scope. Check memory.max and memory.events in x86sim.slice. The limit
does not cover the WSL kernel or unrelated Windows applications.

```bash
export X86SIM_TOTAL_MEM_MAX=3600M
systemd-run --user --scope --quiet --slice=x86sim.slice --unit=mr-x86sim-pair \
  python3 -B tests/benchmark_x86sim.py target/release/mobile-runner \
  artifacts/counter.ipa mr-a mr-b --rounds 20 --seconds 1800 \
  --progress-seconds 60 --windows-csv artifacts/windows.csv \
  --min-windows-mib 1536 --abort-windows-mib 512 \
  --reclaim-mib 768 > artifacts/pair.jsonl
```

Inspect the final host sample and the shutdown result even when a phase
fails. The emergency stop closes MCP input. The runner must drain any
in-flight boot before reclaiming memory. An omitted or failed phase
provides no throughput or stability measurement.

The measured endurance configuration uses `--reclaim-mib 768`. It requests
file-cache reclaim from the parent x86sim.slice after the isolation
check, once before the single counter measurement and once before the
pair. This requires a delegated cgroup v2 with memory.reclaim and
per-request swappiness support. Run on a dedicated distribution with
no other x86Sim users of this slice. No global cache or swap setting
is written. Reclaim can be partial and can increase subsequent disk reads.
Each event includes file cache, file refaults, memory pressure and
out-of-memory counters before and after the request. Report these trials
separately. Omit the option for a control run without reclaim.

For an independent 15-second scrolling test, remove the second phone,
`--min-windows-mib`, `--seconds` and `--progress-seconds`, and add
`--demo-ipa artifacts/SauceLabs-Demo-App.ipa`. The benchmark terminates
the counter app before loading the catalog. Running the larger app on
the pair at the counter's resource limits has caused a guest OOM kill.

### Measure a live group awake, asleep and when it wakes

Name powered-off test profiles on the Linux or WSL host that runs x86Sim:

```bash
python3 -B tests/benchmark_x86sim_group.py target/release/mobile-runner \
  mr-1 mr-2 mr-3 mr-4 --ipa artifacts/counter.ipa --out artifacts/group.json
```

The script starts the profiles as one live group and installs the counter.
It samples the group at rest, waits for the automatic pause and samples it
again, right away and after x86Sim had time to compress the memory. Then it
times the first verified tap on each phone and the next one. At the end it
stops the phones, also after Ctrl-C. It changes no setting of the host and
uses the x86Sim launcher that Mobile Runner uses.

The table splits the CPU time between the phones, the GPU helper they
share, the x86Sim launcher and Mobile Runner. Everything else on the host
counts as other, also phones that were already open. The JSON report adds
the memory of each part, the time of each boot, swap, KSM and kernel
details. It leaves out the names of the profiles and your folders. After
the starts, the default delays take about seven minutes for four phones
and up to a quarter of an hour for forty. Add `--perf 20` to also record
where the awake group spends its CPU time, if the host lets your user run
`perf`. Without `--ipa` the script times element lists instead of taps.

If x86Sim refuses the pause, the report gives the reason and ends after
the awake sample.

## Plan before boot

The two-counter script accepts `--start-budget-mib RAM COMMIT` and
`--second-budget-mib RAM COMMIT` in addition to `--min-windows-mib`.
Use an estimate for the whole setup before A, then only the remaining
cost before B. At each checkpoint it subtracts each estimate from the
corresponding five-second Windows minimum. Both projected balances must
cover the reserve. The event records both projections. A refusal stops
the benchmark without sending that boot command.

For the scoped two-iPhone counter trials on this PC, take the drop from
each pre-boot minimum through the end of the short paired phase. The
largest RAM and commit drops across trials 4–7 were 3,697 and 3,516 MiB
before A and 657 and 717 MiB before B. Rounding each up to 64 MiB gives
`--start-budget-mib 3712 3520 --second-budget-mib 704 768`.
These estimates include desktop activity. They are retrospective and
specific to these profiles. In a replay, both checks accepted trial 7.
They would also have admitted trial 1, which used a different, unbounded
setup and ran short of RAM. Recalibrate for a different app or engine.
The host estimate cannot detect an individual Linux cgroup hitting its
own limit.

## One Android and one iPhone

The Windows [mixed benchmark](../../tests/benchmark_mixed.py) uses one
Mobile Runner MCP server with two workers. Use a disposable Android 15
AVD, the [instrumentation reader](../../android-ui/Reader.java) and the
same counter for both platforms. The iPhone boots first. Its heavier
startup phase ends before Android gets the host GPU and starts booting.

Use an executable Linux wrapper as `MOBILE_X86SIM_BIN`. Windows does
not automatically export a WSL terminal's shell variables. In the
wrapper, export the dedicated X86SIM_DATA, X86SIM_CACHE, HOME-relative
paths and template settings above. Check the data mount. End the
wrapper with these lines, replacing the launcher path if necessary.

```bash
export X86SIM_TOTAL_MEM_MAX=2640M X86SIM_MEM_MAX=2500M
exec systemd-run --user --scope --quiet --slice=x86sim.slice \
  --unit="mr-x86sim-win-$$" "$HOME/mr-build/launcher/x86sim" "$@"
```

In Windows PowerShell, start the Windows sampler with a fresh file,
then run the following in a second shell. Use the actual distro name
and absolute Linux path of the wrapper. Set the budgets from local
measurements. The first budget covers the whole pair from the initial
Windows sample. The second covers only the additional draw after iOS
is ready. The estimates overlap, so never add them.

```powershell
$env:MOBILE_X86SIM_DISTRO = 'MobileRunner'
$env:MOBILE_X86SIM_BIN = '/home/mobile/mr-build/mixed-launch'
$env:MOBILE_ANDROID_UI_APK = (Resolve-Path artifacts/mobile-runner-ui.apk).Path
$env:MOBILE_ANDROID_ACCEL = 'on'
$env:MOBILE_ANDROID_GPU = 'host'
$env:MOBILE_ANDROID_VULKAN = '0'
$env:MOBILE_ANDROID_QUICKBOOT = '0'
$env:MOBILE_ANDROID_CONSOLE = '0'
$env:MOBILE_ANDROID_LCD_SCALE = '0.4'
$env:MOBILE_ANDROID_CORES = '1'
$env:MOBILE_ANDROID_RAM_MB = '1536'
$env:MOBILE_ANDROID_BOOT_TIMEOUT_SECS = '260'
$env:MOBILE_ANDROID_ADB_TIMEOUT_SECS = '30'
python -B tests/benchmark_mixed.py target/release/mobile-runner.exe MobileRunner mr-a `
  artifacts/counter.apk artifacts/counter.ipa --windows-csv artifacts/windows.csv `
  --start-budget-mib 3584 5376 --android-budget-mib 2304 3328 `
  --reclaim-mib 1536 --admission-wait 100 --rounds 20
```

The admission wait polls host memory only. It never retries a boot.
The benchmark uses a 1,536 MiB reserve by default, checks the reader
identity, warms up each guest, checks independent increments and then
alternates sequential and parallel batches. Each request taps the
current label and waits for the next exact label. The final snapshot
must contain the new count. Per-device samples end when that response
arrives. The combined time ends after the client validates both pages.
Neither includes a model call, screenshot encoding or human input.

### Native Linux with a dedicated GPU

Use the same patched launcher and an installed, powered-off test phone.
Keep the data directory, cache, runtime and feature set stable across
sessions. On the GPU host, choose `xsim gpu mr-t4 set auto` in place of
the template's CPU setting and check `xsim gpu mr-t4` and `xsim check`.
Build the lean AOT image before timing. If a wrapper uses a separate
filesystem namespace, the resolved path of the IPA must be readable at
the same absolute path inside it. Install `unzip` there and verify the
actual conversion before booting. The launcher can pass its host check
without this tool. Use an empty work directory visible to the launcher.

```bash
xsim devapp convert "$PWD/artifacts/counter.ipa" --work "$PWD/artifacts/staged-counter" --json
```

Check KVM access with `emulator -accel-check`. With the Linux emulator
using GLX, even a headless guest needs access to a working X display.
The benchmark machine used its existing NVIDIA X server on `:0`.
Check the OpenGL renderer on the selected display before starting the
guest. Never grant extra clients blanket access to the display.

```bash
export DISPLAY=:0
export MOBILE_ANDROID_UI_APK="$PWD/artifacts/mobile-runner-ui.apk"
export MOBILE_ANDROID_UI_TAP=1 MOBILE_ANDROID_ACCEL=on
export MOBILE_ANDROID_CORES=2 MOBILE_ANDROID_RAM_MB=2048
export MOBILE_ANDROID_GPU=host MOBILE_ANDROID_VULKAN=0
export MOBILE_ANDROID_CONSOLE=0 MOBILE_ANDROID_QUICKBOOT=0
export MOBILE_ANDROID_BOOT_TIMEOUT_SECS=240 MOBILE_ANDROID_ADB_TIMEOUT_SECS=30
export A64_BOOTWATCH=0 X86SIM_JETSAM=0
python3 -B tests/benchmark_mixed.py target/release/mobile-runner MobileRunner mr-t4 \
  artifacts/counter.apk artifacts/counter.ipa --linux-ios-first --linux-ram-mib 4096 8192 \
  --reserve-mib 2048 --rounds 20 >mixed-linux.jsonl
```

Set `MOBILE_X86SIM_BIN` to the prepared launcher or wrapper first.
The Linux budgets are admission estimates for Android and then iOS.
The runner checks each against the lower of host available memory and
visible cgroup headroom, keeping the reserve separate. The sampler
records memory, swap and host CPU usage during the full run and the
timed comparison. It does not impose a memory limit or shut down a
running device. The iOS boot deadline of 900 seconds accommodates
first-time setup. Set `MOBILE_X86SIM_BOOT_TIMEOUT_SECS` to change it,
from 1 to 1,800.

The example disables the launcher's automatic boot retry and keeps idle
iOS services resident on a high-memory host. Omit `X86SIM_JETSAM=0` on
memory-constrained machines. The benchmark
first checks the archive with `devapp inspect`. With `--linux-ios-first`,
Android starts only after the iOS app completes a verified increment.
Android installation overlaps a read-only iOS check. One isolated
increment per platform precedes 20 sequential and 20 parallel batches.
Both devices stay awake throughout the comparison. The expected final
counters are 41 on Android and 42 on iOS. Omit `--linux-ios-first` to
start Android first and measure 40 extra Android-only increments before
starting iOS. The Android counter then ends at 81.
