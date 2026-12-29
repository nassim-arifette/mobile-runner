# Mobile Runner MCP tools and improvement priorities

## Using the managed server

Run `mobile-runner tools` to see the same catalog as a modern MCP client's `tools/list`. The managed server offers **52 tools**, all with input schemas and behavior hints. **42 tools** also publish an `outputSchema` and return `structuredContent` alongside the original text. The 2024-11-05 protocol retains text and PNG responses without those extra fields. Screenshots remain inline PNGs in every version.

### Discover a device and protect the next action

Call `sessions` with `{"capabilities":true}`. An empty server returns `{"sessions":[]}` in structured data and `[]` in text. Each live row includes the target name and a numeric session. Check `capabilities.tools`, `capabilities.limits` and any `press_key.keys`. If `capabilities.available` is false, check again when the device is free. Discovery reads session metadata and leaves paused devices asleep.

If an emulator started by Mobile Runner exits, the next `sessions` call can detect the exit locally, retire its session and release its port. A busy runner remains visible. An attached phone stays attached. Each device group cleans up its own temporary sessions. Refresh the session number before sending input to a replacement, even if it uses the same Android serial.

Use the returned `target` and `session` together on subsequent calls, including `stop`. A name can be reused after a device is closed. The server checks the number while holding the device lock. After reconnecting or restarting Studio, fetch fresh numbers. They are scoped to one running server.

The examples below show the `params` for individual `tools/call` requests. Replace the sample target names, session numbers and UI fields with values from your own server.

```json
{"name":"snapshot","arguments":{"target":"pixel","session":17,"selector":{"actionable":true},"limit":30}}
```

Filters combine exact `id`, `label`, `value`, `role`, `actionable` and `focused` criteria. Role matching ignores ASCII case. Filtering precedes pagination. On `tap_element` and `tap_and_observe`, `selector` requires one visible match by default. A disabled element or an ambiguous result stops the tap. Narrow the selector or choose an explicit zero-based `occurrence`. Use `strict:false` only when the first match is acceptable. On vphone, use a label or pixel coordinates for taps.

Build selectors from the fields in `snapshot`. If a label repeats the
identifier, the compact element keeps only `id`. For example, the iOS
counter exposes `{"id":"Count 10"}` while the Android counter exposes
`{"label":"Count 10"}`. The convenience `label` argument of `wait_for` can
also match an identifier on x86Sim. A selector compares each field exactly.

### Check the selected page before tapping

Use the numeric `session` from `sessions` for both calls. Copy the first
response's `tag` into `if_tag` and repeat the same snapshot options,
including the filter and any offset and limit. Replace the sample tag.

```json
{"name":"snapshot","arguments":{"target":"pixel","session":17,"selector":{"role":"button"},"limit":20}}
```

```json
{"name":"tap_and_observe","arguments":{"target":"pixel","session":17,"if_tag":"0123456789abcdef","snapshot":{"selector":{"role":"button"},"limit":20},"selector":{"id":"checkout"},"expect":{"visible":{"id":"order_confirmation"}}}}
```

The runner checks the page and resolves the exact selector hit from one
fresh UI read. It refuses to tap on `SESSION_CHANGED`, `SNAPSHOT_CHANGED`,
`INCOMPLETE_SNAPSHOT` or `ELEMENT_OUTSIDE_SNAPSHOT`. Inspect the device
again before choosing another action. A repeated row is eligible only
when the chosen occurrence is in the page. A changed clock outside a
filtered page will not invalidate it. Include any relevant context such
as a price in the inspected page. Unexposed values, screen pixels and
changes after the read remain outside this check.

The guard requires a selector. A label or coordinate pair alone cannot
identify a row. `snapshot.previous` only reduces response size and, if
provided, must match `if_tag`. In `run_matrix`, pin `sessions` for every
recipient of a guarded step. Use separate steps with `only` when devices
have different tags. Malformed guards are rejected before the first
step even with `preflight:false`. A later UI change can stop a device
after earlier steps have run. It does not roll them back.

### Find an item and confirm an action

```json
{"name":"scroll_until","arguments":{"target":"pixel","session":17,"selector":{"id":"checkout"},"x":480,"y":1400,"to_x":480,"to_y":420,"max_swipes":4,"timeout_ms":8000}}
```

Choose gesture coordinates in screenshot pixels inside the scrollable area. The tool checks the current screen first, never taps, and returns `found`, `swipes`, `reason`, `observation` and the last successful `snapshot`. The stop reasons are `matched`, `unchanged`, `max_swipes`, `timeout` and `observation_error`. An unchanged visible tree is a useful stopping signal even when a list has no explicit end marker. Defaults are five swipes, 300 ms per swipe and a 10 s search budget. Limits are 20 swipes and 60 s. With `max_swipes:0` the tool only inspects the current screen. Outstanding driver reads may finish after the deadline.

```json
{"name":"tap_and_observe","arguments":{"target":"pixel","session":17,"selector":{"id":"checkout","role":"button"},"expect":{"visible":{"id":"order_confirmation"}},"timeout_ms":8000}}
```

Check `tapped` and `matched` separately. A spinner can change the screen before the confirmation appears. After an acknowledged tap, a timeout or lost read yields `tapped:true` with `observation_error`. Continue with `wait_for` or inspect the current screen. Never repeat the tap solely because the confirmation was lost.

```json
{"name":"wait_for","arguments":{"target":"pixel","session":17,"expect":{"absent":{"id":"progress"}},"timeout_ms":5000}}
```

Use one of `visible`, `absent`, `enabled` or `disabled` per expectation. A `value` filter can check an exact state. The probe checks the visible tree independently of page size. An incomplete tree cannot prove absence. A failed `wait_for` deadline returns `EXPECTATION_TIMEOUT`.

### Use platform controls

On Android, request `android_action` with `action` set to `list`. Each entry in `actions` includes an `inputSchema` for its `arguments` object. The list reflects the session's actual controls. An owned emulator in a Windows job can offer an additional host memory action. Physical devices exclude emulator-only operations. Older callers can keep sending a `value` string instead of `arguments`.

```json
{"name":"android_action","arguments":{"target":"pixel","session":17,"action":"gps","arguments":{"latitude":48.85,"longitude":2.35}}}
```

On x86Sim, request `x86sim_action` with `tool` set to `list`. The managed server binds the phone to the session. Pass only the fields advertised for that tool. Both platform catalogs are available while paused.

```json
{"name":"x86sim_action","arguments":{"target":"iphone","session":18,"tool":"list"}}
```

Use `check_x86sim` before troubleshooting boot. Review `diagnosis.failed_checks`, `warnings` and `next_check`, then inspect the selected phone's `diagnosis`. Host checks can warn about a memory limit even when a running phone has a working display and input. Unknown observations are `null`. Check the desired app with `wait_for` after the phone becomes interactive.

### Run a check across devices

```json
{"name":"run_matrix","arguments":{"targets":["pixel","iphone"],"sessions":{"pixel":17,"iphone":18},"preflight":true,"steps":[{"name":"wait_for","arguments":{"expect":{"visible":{"label":"Welcome"}},"timeout_ms":5000}}]}}
```

**Preflight validates and then runs the steps.** It checks arguments and known platform restrictions for all targets before starting, then pins the observed sessions. It cannot predict an app's state or guarantee the driver will remain connected. Inspect `results` for each target's outcome. A failed `tap_and_observe` expectation stops that target's sequence. Use `only` to scope a step to selected targets.

### Device groups and selective installs

Studio’s **Device groups** panel uses `run_matrix`. The `farm` field holds the group settings in MCP requests, saved scenarios and results.

The official x86Sim 0.21.0, 0.22.0, 0.22.1 and 0.23.0 launchers and those advertising `mobileRunnerM2` can service several matching device sessions over one MCP process. JSON-RPC IDs route out-of-order replies. Session numbers still pin each installation and input to its device. Discovery and cleanup use separate connections. A missed reply invalidates the affected session. A broken pipe affects every session sharing it. Check the current device state before deciding whether to repeat a command. To isolate the processes, set `MOBILE_X86SIM_SHARED_MCP=0`.

For dedicated x86Sim 0.22.0, 0.22.1 or 0.23.0 low-memory sessions a host can also enable [the density preset](../setup/x86sim/README.md#a-density-preset-for-small-foreground-apps) with `MOBILE_X86SIM_DENSITY=1`. The `devices` result exposes this host setting as `x86sim_density`. A null value signals an invalid switch. A low-memory device group rejects that value before starting any jobs. MCP tool arguments cannot change the active worker's policy. It reduces background services and logging. Use the regular settings when testing those features.

On stock 0.21.0, 0.22.0, 0.22.1 and 0.23.0, simultaneous boot checks can share one `phones_list` read. Each check arriving after dispatch gets a new sample. From 0.22.0 the launcher locks GPU allocation, so a second starter avoids the extra cold-start poll needed by 0.21.0. Mobile Runner skips the CPU sample and reads only the phone it started when `phones_list` offers `cpu` and `phone`, as on [the staged 0.23.0 launcher](../setup/x86sim/README.md#optional-ios-service-routing-for-0210-022-and-0230). The fork has its own status command. Exact-label shortcuts require fork extensions. Set `live` on `list_x86sim` to see the reported `kind` alongside the power state. Each job in a device group requires an independent, powered-off simulator.

To create a persistent test profile from a prepared template, first call `list_x86sim` with `live` enabled. Look for `supports_clone` and choose an independent, powered-off simulator. Use a clean test profile without credentials. The copy includes all apps, accounts and private data. Nothing starts or stays in sync. Disk allocation depends on the filesystem.

```json
{"name":"clone_x86sim","arguments":{"source":"QA 1","name":"QA 2"}}
```

The runner locks both names, checks the live device kind and pairing, then verifies a new ID in the catalog. If the call times out or the catalog check fails, list the devices again before retrying. To deliver only one app to selected running devices, use a pinned install matrix.

With a compatible x86Sim launcher, request prepared code status only for the profiles of interest. This is separate from measuring live memory.

```json
{"name":"list_x86sim","arguments":{"cache_for":["QA 1","QA 2"]}}
```

You can run the same check in a terminal with `mobile-runner list-x86sim --live --cache-for "QA 1" --cache-for "QA 2"`. Both interfaces reject empty selections, repeated names and invalid names before starting the launcher. Every selected profile has to exist, be installed and have an unambiguous name. When using a [custom cache](../setup/x86sim/README.md#checking-a-custom-translation-cache), check the launcher's version and settings before interpreting an empty image.

Each `code_groups` entry contains a list of profile names, `code_mib`, the count of `current_profiles` and a `room_low` flag. Profiles only match when the launcher reports the same nonempty code image, translator version and size. This check cannot establish which pages are mapped or the amount of RAM saved. It does not expose cache paths, build code or start devices.

Use `run_matrix` for 1–64 unique target names. With live sessions, set `parallelism` to 1–8 to bound execution. Results keep the input order. A queued call pins the sessions it observes before dispatch. Include the session numbers from `sessions` to also guard against replacement since the last listing.

The response for a live group reports its worker limit in `parallelism`.
An explicit value always takes priority. The usual default is eight
workers. On Linux, if more than eight Android emulators started by
Mobile Runner have an applicable `launch` step, the live call defaults
to two workers. This limits concurrent activity starts. A later call
with only taps can use eight again. Each emulator counts once, even
with multiple launch steps. Attached devices do not count toward the
threshold. For a new device group, `farm.parallelism` reports the worker limit, which defaults to one.

For new devices, omit `sessions` and give one recipe per target in `farm.devices`. This example validates a live group and reads the current memory budget. Replace the AVD and phone names with installed test profiles.

```json
{
  "name": "run_matrix",
  "arguments": {
    "targets": ["pixel-a", "pixel-b", "test-ios"],
    "steps": [],
    "parallelism": 1,
    "farm": {
      "plan_only": true,
      "keep_running": true,
      "reserve_mib": 768,
      "pressure_wait_ms": 4000,
      "devices": {
        "pixel-a": {"avd": "MobileRunnerFarm35"},
        "pixel-b": {"avd": "MobileRunnerFarm35", "options": {"memory_mb": 768}},
        "test-ios": {"x86sim": "iPhone 17 Pro"}
      }
    }
  }
}
```

- A valid plan returns `ok` even if an individual `fits_now` is false or unknown. Each estimate is per job. It does not reserve RAM or check runtime availability. Discover Android templates with `devices` and power state with `list_x86sim` using `{"live":true}`. Live discovery can start WSL. The runner rechecks iOS power under the device lock.
- `fits_now` checks each boot independently. `fits_live_group` estimates which jobs fit together in target order, allowing `retained_mib` for each already running guest. The runner rechecks the host before each actual start. A live group can be smaller if other applications need RAM.
- In Studio, **Wait between starts** lets a live group of two or more devices wait 4 s (default), 15 s, 30 s or 60 s in total between starts. Choose **Don’t wait** for an immediate admission decision. This setting leaves the memory reserve in place. It does not apply to a single device or a saved test.
- A live group shares one `pressure_wait_ms` budget (0–60000 ms, default 4000). Between boots, a temporary RAM shortfall or a high load reported by x86Sim can delay the next start only when the original group estimate fits. A load delay rechecks available memory, control of the target, its identity, pair settings and power state before starting. `pressure_holds` counts delayed targets and `pressure_waited_ms` reports scheduled delays. When present, `x86sim_load_waited_ms` is the part of that total spent waiting for CPU load. No boot is replayed. A separate reserve check before publishing a device can still release the new device.
- Set `plan_only` to false to start. `keep_running` requires empty steps, width one, and no evidence or snapshot. Use `farm.started` and the successful rows with `session` and `kept_awake` as the live inventory. Stop each when finished. During startup, wait for the group reply before acting on rows with `farm_reserved`.
- A live group stays awake by default. Set `farm.idle_pause_secs` (1–86400) to pause each device after that many seconds without a call. A device can already pause while the rest of the group starts. The next call on a paused device resumes it first, so no explicit `resume_device` is needed. Its apps do not run, and they receive no messages or notifications until then. Rows then return `kept_awake: false`, and `sessions` shows `idle_pause_secs` and `sleeping`. If a device cannot pause, it stays usable and `idle_pause_error` says why. This delay applies to the group even with `MOBILE_IDLE_PAUSE_SECS=0`. Paused devices keep their full memory estimate, so they do not make room for more starts.
- A live start can return `farm.retry_targets` in request order. No retry runs on its own. After resolving the reported failure, pass those exact names in `targets`, select their original recipes in `farm.devices`, keep the reserve, and use `steps: []`, `parallelism: 1` and `farm.keep_running: true`. Drop `trim_after_boot` when no Android copies remain. Existing sessions stay live. The new request rechecks memory and device ownership. A stop error, an unknown failure, a preview or a test with actions produces no retry list.
- For temporary workers, omit both flags and provide steps. The runner validates all recipes and steps, starts workers one at a time, overlaps tests up to the requested width, then stops each guest. Read `boot_ms`, `stop_ms`, `farm.duration_ms` and `farm.peak_active`. Android always uses a disposable copy. x86Sim needs a unique powered-off profile and its writes persist.
- Check every result. `FARM_LOW_MEMORY` means the target did not start. Free memory or reduce the guest size and submit only the jobs that did not start. `FARM_STOP_FAILED` blocks further admission until that call ends. Verify the device state before any new run. Do not retry an installation or action based only on a lost response.

To check the cost of selected live sessions, pass their current session numbers to `sessions`. The usual list comes back with an extra `performance` object on just those rows. This works while a device is busy. A stale selection returns `SESSION_CHANGED`. Omit `measure` for cheap metadata polling.

```json
{"name":"sessions","arguments":{"measure":{"pixel-a":1,"pixel-b":2}}}
```

**Optional shared RAM budget on Linux.** Set `farm.budget_shared_ram` and `farm.keep_running` to `true` for three or more copies of one Android 11 or 15 AOSP ATD. Use compact Quick Boot with the default RAM, software graphics and a matching file-backed RAM image. Exclude other devices and omit `trim_after_boot`. For the same check in `tests/benchmark_farm.py`, use `--budget-shared-ram` with `--quick-boot`.

Planning stays conservative. At a live start that would exceed the original estimate, the runner rechecks every earlier copy. It needs complete PSS readings, zero swap and resident pages common to the whole group. If an earlier start failed or a session changed, the estimate stays unchanged. A row’s `shared_allowance_mib` applies only to that one decision. Never add these values across rows or subtract them from PSS.

The allowance covers at most half the potential savings. For the earlier copies the runner still budgets at least their total guest RAM or their measured PSS plus 64 MiB per device, whichever is higher. The new device needs its full boot budget and the host reserve. Recheck the group under load to catch growth from private writes.

**Optional startup trim for a live Windows group.** Use `farm.trim_after_boot` with `keep_running` on a prepared Android 11 or Android 15 AOSP ATD. Every copy must use the same template, the preset RAM (512 or 640 MiB), software graphics, two cores, a 30% display and Vulkan off. The compact settings below supply these defaults. Use this for small, known apps. The first actions can take longer and heavier workloads can grow beyond the estimate.

```json
{
  "name": "run_matrix",
  "arguments": {
    "targets": ["copy-a", "copy-b"],
    "steps": [],
    "parallelism": 1,
    "farm": {
      "keep_running": true,
      "plan_only": true,
      "trim_after_boot": true,
      "reserve_mib": 768,
      "devices": {
        "copy-a": {"avd": "MobileRunnerShared30", "options": {"compact": true, "quick_boot": true}},
        "copy-b": {"avd": "MobileRunnerShared30", "options": {"compact": true, "quick_boot": true}}
      }
    }
  }
}
```

Check `fits_live_group`, `farm.commit_available_mib` and `farm.commit_per_copy_mib`. The preview assumes the snapshot will restore. Set `plan_only` to false to start. Successful Android rows report `trimmed_after_boot` and the actual allowance in `retained_mib`. A copy that cannot be verified or trimmed keeps the normal allowance. `farm.trimmed` counts successful trims. The runner keeps the full startup estimate against Windows commit for every live guest. Verify the app under load before increasing the group size.

You can mix x86Sim profiles with these Android copies. Include each profile in both `targets` and `farm.devices`, in any position. Only eligible Android rows receive a trim. At least one Android copy is required when the trim flag is set. All copies must come from the same prepared template. Each x86Sim row retains its own `estimated_mib` and omits `trimmed_after_boot`. The commit budget adds the actual startup estimates of the devices kept so far. A refused start costs nothing and cannot unlock a shared launcher discount. If Windows loses a memory reading, the group stops admitting devices until it can verify both counters.

For a live Android emulator with `can_trim_memory: true`, use one Windows working set trim after the app has warmed up. Pin the session and check its `android_action` list first. This operation accepts no value, PID or nested arguments. It rejects paused devices without waking them.

```json
{"name":"android_action","arguments":{"target":"pixel","session":17,"action":"trim_memory"}}
```

Compare the same measured sessions before trimming and after repeating the workload. Windows may fault pages back into RAM, so avoid repeated trims. The additional `private_commit_mib` is separate from resident cost and appears in a group total only with complete readings.

Modern MCP clients receive `structuredContent.accounting` with `selected`, `measured`, and the list of missing targets. `proportional_mib` appears only with complete coverage. If every device supplies a private breakdown, `private_mib` plus `common_share_mib` equals that total. The latter is the selected share of common pages. It cannot identify which other devices use those pages. `sample_span_ms` is the difference between the oldest and newest reported sample times. The measurements can overlap with other activity.

On Windows and Linux, select at least two read-only Quick Boot copies of one AVD to check `accounting.snapshot_overlap_mib`. Each selected row repeats this same group value in `performance.snapshot_overlap_mib`. Count it once. It measures the intersection of shared resident offsets in the same full startup image. Zero means no observed overlap. A missing field means the full selection could not be compared. Keep it separate from proportional cost and app memory. These samples include system pages and cannot attribute a saving to one APK.

On Linux this check requires a complete private mapping of the same `ram.img` in each owned emulator process. The runner compares file identities and uses the kernel's [page table flags](https://docs.kernel.org/admin-guide/mm/pagemap.html) to count present file pages without the exclusive or swapped flags. It checks each mapping and process identity again before publishing the result. A serialized `ram.bin`, a mixed selection, restricted access to the page tables, a busy sampler or an incomplete scan produces no value. The three-second scan budget applies only to explicit group measurements. Routine performance polling skips the scan.

A separate `gpu_helper_share_mib` apportions each reported helper across all its users, including unselected ones. `gpu_helper_users` without a share indicates insufficient user counts. Helper charges, swap and KSM mappings are outside the proportional total. The plain text array is unchanged.

For clients that read the array, sum `performance.resident.proportional_mib` where available. If absent, use `performance.memory_mib` only when `memory_kind` is `pss`. Count other rows as missing. A separate GPU helper can serve multiple phones. The [measurements](../PERFORMANCE.md#device-group-measurements) explain why shared totals and guest RAM differ from physical memory usage.

For a selection containing only x86Sim devices on Linux or Windows with WSL, `accounting.translated_overlap_mib` can report common resident offsets in translated runtime files, their indexes and the 0.21 prelude. Select at least two different running phones. Each selected row repeats the same group value. Count it once. The check requires stable process trees, `/usr/bin/python3` on the Linux host and access to file mapping metadata. A verified zero differs from an unavailable comparison. A missing value leaves ordinary proportional measurements usable. Device identifiers, addresses, paths and page numbers are not included in this counter.

If the full comparison is unavailable, Mobile Runner can return `accounting.springboard_overlap_mib` instead. This compares the one stable SpringBoard process under each selected launcher. The same offsets must be resident and marked shared on **every** selected phone. A missing, ambiguous or restarted SpringBoard invalidates this comparison. The value covers only the home screen process. Never combine it with a full comparison, add it to PSS, or treat it as app memory saved.

Linux and WSL may also report `performance.ksm_mapped_mib` and `performance.swap_pss_mib`. Each field requires coverage of the entire measured process tree. KSM counts merged mappings at their full size, including duplicates within a device. Swap PSS apportions swapped pages separately. Keep both out of the resident total. A missing field means unavailable.

When every Linux process exposes its whole-process KSM flag, compare `performance.ksm_merge_any_processes` with `performance.processes`. A count of zero means no process opted in across its entire address space. Individual regions can still be eligible. A positive count describes eligibility, while `ksm_mapped_mib` measures mappings that have already merged. Neither reports physical savings. Do not treat an omitted counter as zero.

### Experimental firmware

When `list_x86sim` reports `supports_firmware: true`, use `include_firmware` to read offered firmware IDs, sizes and installation state. Only use the second call after the matching row reports `installed: true`. Copy both `model` and `id` from that row. Downloads require confirmation in Studio.

```json
{"name":"list_x86sim","arguments":{"include_firmware":true}}
{"name":"create_x86sim","arguments":{"model":"iPhone 14","firmware":"iPhone14-7_27.3.1_24C101","name":"Firmware QA"}}
```

A firmware ID and a simulator runtime are mutually exclusive. Creation leaves the device powered off. Check the [memory and disk requirements](GUIDE.md#experimental-firmware-devices) before starting a retail profile individually. Use simulator profiles for device groups.

### Install on exactly the chosen copies

For one local APK on two selected live devices, supply the path once. Leave the other targets out. Use an IPA compatible with the target engine for iOS.

To select by count, choose the first N eligible rows in the intended order and keep the returned target and session pairs. Reuse those pairs for every check. If a target is replaced, stop and refresh the selection. Never substitute another device just to reach N. To verify the distribution, check `app_status` on all recipients and at least one unselected control before and after the install. An existing app on a control should remain unchanged.

Studio sends a checked group one archive through `/upload-group`. The response contains a single `apk_sha256` or `ipa_sha256` for the bytes received, alongside each installation result. The hash identifies the uploaded file even if a device fails. An IPA is unpacked on installation. Use `app_status` with its bundle ID to check presence and exercise the app to verify separate state. The installed APK comparison and skip options apply only to Android.

For a reproducible Android test, use the [device group benchmark](../PERFORMANCE.md#device-group-measurements) with `--copies 4 --recipients 3` or `--copies 4 --select 3 1 4`. These are benchmark options. The MCP request below uses explicit session pins.

```json
{
  "name": "run_matrix",
  "arguments": {
    "targets": ["pixel-a", "pixel-b"],
    "sessions": {"pixel-a": 1, "pixel-b": 2},
    "preflight": true,
    "parallelism": 2,
    "steps": [{"name": "install", "arguments": {"path": "/builds/counter.apk"}}]
  }
}
```

**Avoid reinstalling an identical APK.** Add `skip_matching_apk` to an Android `install` step, alongside `name` and `arguments`. Use the exact package ID. Mobile Runner enables preflight and stages one temporary file per conditional step, up to 256 MiB per file. Every worker compares a fresh installed single-APK SHA-256 against the bytes actually staged. The device lock covers comparison and installation.

```json
{
  "name": "run_matrix",
  "arguments": {
    "targets": ["pixel-a", "pixel-c"],
    "sessions": {"pixel-a": 1, "pixel-c": 3},
    "steps": [{
      "name": "install",
      "arguments": {"path": "builds/counter.apk"},
      "skip_matching_apk": "org.example.mobilercounter"
    }]
  }
}
```

Replace the example session numbers with the values from `sessions`. A successful check counts as a completed step. A row with `unchanged_apk_steps: [1]` means no install command was sent in step 1 on that device. Later steps still run. If a comparison is unavailable or the file differs, the normal installation proceeds. An invalid package name or a non-Android recipient fails preflight. Omit the option for a forced reinstall. Split packages and Apple builds do not support this comparison.

To verify one app, call `app_status` on each session of interest. It uses an exact Android package name or x86Sim bundle ID. You can also check an unselected control with a separate read. This never installs, launches or resumes a device.

```json
{"name":"app_status","arguments":{"target":"pixel","session":17,"id":"org.example.mobilercounter"}}
```

Android callers can also pass `verify_apk_sha256` with the full 64-digit SHA-256 of their APK. A group APK upload returns `apk_sha256` from the single incoming stream. A successful comparison returns `apk_matches` as a boolean. An absent field means the comparison was not made. Treat an absent app, a paused session, a split package, and an unreadable or changing file as distinct from a mismatch. Run this optional check after memory sampling to avoid warming the guest file cache. A match verifies file contents at the time of the check. It says nothing about app data, process isolation, or physical page sharing. IPA archives are unpacked, so this check is unavailable on x86Sim.

A paused session returns only `id` and `paused: true`. Otherwise check `installed` and, when available, `running`. Read `memory_mib` with `memory_kind`. Android `guest_pss` is the main process's proportional RAM inside Android. `swap_pss_mib` reports its proportional swap when available. On x86Sim, `process_rss` sums resident mappings across reported app processes and can count shared pages multiple times. Omitted values are unknown. Never add these app readings to emulator totals.

Studio's authenticated `POST /upload-group` accepts a raw file of up to 256 MiB with `X-Mobile-Ext: apk` or `ipa` and a JSON array of live session numbers in `X-Mobile-Sessions`. It validates the whole selection, stages one temporary file, and runs an installation matrix with at most two installers. Mixed incompatible targets, stale sessions and duplicates are rejected. The existing `/upload` remains single-device only.

### Recover from a failed call

When `isError` is true, read `structuredContent.error` on modern clients. It carries `code`, `target`, `phase`, `effect` and `retryable`. The text contains the human-readable detail. The effect refers to the requested operation.

| Code | Recovery |
|---|---|
| `NO_SESSION`, `SESSION_CHANGED` | Read `sessions` again and verify the intended device before acting. |
| `AMBIGUOUS_SELECTOR`, `ELEMENT_NOT_FOUND`, `ELEMENT_DISABLED` | Inspect a fresh snapshot and refine the filter or wait for the control. |
| `INVALID_ARGUMENT`, `UNSUPPORTED_OPERATION` | Check the tool schema and target capabilities. |
| `MANUAL_CONTROL` | Wait until the person releases the device in Studio. |
| `STUDIO_BUSY` | Retry after a delay when `retryable` is true. |
| `EXECUTION_FAILED` | If `effect` is `unknown`, inspect the device before taking further action. A lost reply can follow an accepted action. |

## Improvement tracker

The original 15 priorities below include future acceptance tests. The status column distinguishes shipped behavior from remaining work. Partial items still need short-lived references and parent filters (3), a matching Android boot diagnosis (5), container detection (6), simulation steps in matrices (9), or snapshot deltas (11).

## P0 · Make actions dependable

| # | Status | Goal | What the agent gains | Acceptance test |
|---|---|---|---|---|
| 1 | Available | Add optional `capabilities` to each `sessions` row, alongside its session identifier | Discover supported operations, argument schemas, engine restrictions and reasons for unavailable actions. Distinguish managed tools from native-only tools. | An attached Android phone excludes emulator GPS simulation. A Wear OS emulator advertises rotary input when supported. A paused session remains paused during discovery. |
| 2 | Available | Add `outputSchema`, `structuredContent` and typed errors | Preserve existing text while returning stable fields such as `code`, `phase`, `target`, `retryable` and `effect`. Start with `sessions`, `snapshot` and `run_matrix`. | A missing target produces `NO_SESSION`. A dropped connection after a tap produces `effect: unknown` and no automatic replay. An old client still gets its text or PNG. |
| 3 | Partial | Extend `snapshot` and `tap_element` with selectors and short-lived references | Select by ID, role, label, parent or explicit occurrence. Bind references to the session and observed screen. Offer a strict mode for ambiguous matches. | On a list with two “Delete” buttons, strict mode reports two candidates. A reference captured before a reorder or reconnect cannot delete the wrong row. |
| 4 | Available | Add `expect` to `tap_and_observe` and `wait_for` | Check a meaningful outcome such as an element appearing, disappearing, becoming enabled or changing value. Preserve separate action and observation results. | A tap starts a spinner. Only the expected confirmation completes the step. On timeout, report the last observation and perform exactly one tap. |
| 5 | Partial | Extend `wait_ready` and add a read-only boot diagnosis to `check_x86sim` and Android startup reports | Separate missing image, insufficient memory, process start, home screen, input availability and app readiness. Report the last successful phase and a suggested check. | A running process with an unresponsive input service never qualifies as interactive. A missing runtime is reported before a long wait. No reset, download or reboot occurs during diagnosis. |

The [MCP tools specification](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) describes structured results and compatibility with text clients. Use object envelopes for lists and accurate annotations for operations with predictable effects. An action dispatcher that can mutate a device must not be advertised as read-only.

## P1 · Reduce round trips during real tests

| # | Status | Goal | What the agent gains | Acceptance test |
|---|---|---|---|---|
| 6 | Partial | Add `scroll_until` | Search a list in a specified container with a direction, deadline, gesture cap and end-of-list detection. | Stop when the requested item appears or the list stops moving. Return the item reference and gesture count. |
| 7 | Planned | Add `fill_form` | Resolve fields, clear or replace text, support Unicode where available and verify each ordinary value. Keep secure input out of returned data and logs. | Enter “Zoë García” and “東京” unchanged on a supported backend. Report unsupported input before changing a field. Never echo a password. |
| 8 | Available | Add typed `arguments` to `android_action` and normalize discovery with `x86sim_action` | Replace guesswork around strings such as GPS coordinates and sensor triples. Keep the existing Android `value` format for old clients. | The agent discovers latitude and longitude ranges, submits numbers and gets a field-specific error for invalid values before dispatch. |
| 9 | Partial | Extend `run_matrix` with preflight and assertions | Validate every step against each target before acting. Support `tap_and_observe`, typed conditions and explicitly allowed simulation actions. Reuse `only` for platform differences. | An unsupported watch operation is caught before any other target is modified. An assertion failure identifies the target, step, expected state and observed state. |
| 10 | Planned | Expose progress and cooperative cancellation to MCP clients | Surface boot, image installation and matrix progress outside Studio. Stop at a safe boundary and report completed work. | Cancelling after step 3 prevents step 4, leaves attached devices online and reports any action still in flight. |
| 11 | Partial | Add `snapshot` filters and an optional delta mode | Request only actionable elements, a subtree, or added, removed and changed elements since a previous tag. | Changing one cart quantity returns the single change. An expired baseline yields a documented full snapshot. Preserve the existing `unchanged` behavior. |

For long calls, follow the negotiated MCP version for [progress](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/progress) and [cancellation](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/cancellation). Reserve cancellation for work the implementation can actually stop.

## P2 · Explain failures and compare platforms

| # | Status | Goal | What the agent gains | Acceptance test |
|---|---|---|---|---|
| 12 | Planned | Add `device_stats` and `diagnose_failure` | Combine Android and x86Sim metrics, foreground app, last successful step, failure screenshot and optional scoped logs. Label guest and host measurements separately. | An app crash and a missing element produce different reports. Missing measurements stay null. Logs remain opt-in. |
| 13 | Planned | Add `compare_screens` | Compare semantic labels, control states and relative layout between Android and Apple. Use masked pixel differences for a same-device baseline. | A missing checkout button is flagged across platforms even with different screen sizes. A clock change inside an ignored area is skipped. |
| 14 | Planned | Add scoped test conditions to `run_matrix` | Set supported conditions such as GPS, network speed, battery or theme for a test and restore the previous values where the backend permits. | A failed test runs cleanup and reports every setting it could not restore. Conditions without a reliable reset require explicit opt-in or a disposable target. |
| 15 | Available | Add a session guard to managed mutations | Let an agent supply the expected session number when acting on a named target. Reuse Studio’s existing matrix session checks. | Reusing the name `pixel-1` for another device invalidates a queued tap and returns `SESSION_CHANGED`. |

## Regression checks

Record MCP calls per successful flow, response bytes, median and p95 completion time, incorrect selections, duplicate taps and failures with a usable diagnosis. Require zero duplicate taps and zero actions on a replaced session in the fault-injection tests. Compare latency only on the same host, image and boot state.
