# Mobile Runner architecture

Mobile Runner ships one Rust executable. The CLI, MCP server and Studio
share the same device sessions and tool definitions. A driver owns its
connection to a device. It does not need to know which client sent a request.

## Follow a request

| Responsibility | Entry point | What belongs here |
| --- | --- | --- |
| Process lifetime | [CLI](../src/cli.rs) | Parse arguments, choose a local or joined session, handle shutdown. |
| Scenario files | [Scenario](../src/cli/scenario.rs) | Decode steps, execute in order and write JSON lines and numbered screenshots. |
| Agent protocol | [MCP](../src/mcp.rs) | Read and write JSON-RPC, identify the caller and stream image replies. |
| Agent contracts | [MCP definitions](../src/mcp/contract/definitions.rs) | Declare the effect of each tool and its structured result or raw output. |
| Concurrent work | [Scheduler](../src/mcp/scheduler.rs) | Bound pending calls and boots, preserve order on overlapping targets. |
| Local HTTP | [Router](../src/studio/http.rs) | Check the host and token, then route short requests, previews and long calls. |
| Human control | [Studio](../src/studio.rs) | Admit calls, record activity and check a hold again when the device becomes available. |
| Device ownership | [Fleet](../src/fleet.rs) | Map names to runners, reserve device identities and coordinate shutdown. |
| One session | [Actions](../src/actions.rs) | Decode a tool call, apply idle policy and dispatch to the active driver. |

For example, an agent's `tap` arrives as a JSON-RPC call. The scheduler
reserves its target. When Studio owns the session, Studio also applies
manual-control rules. Fleet locks that target and rechecks access before
the runner asks the driver to inject the gesture. A failed observation
after a gesture must never cause a second tap.

## Add a tool

1. Define the argument type and register the handler in
   [the tool catalog](../src/actions/tools.rs). This single entry supplies
   the name, JSON schema, description, routing policy and handler.
2. Choose a policy. `HostRead` needs no target. `HostWrite` also reserves
   the shared MCP configuration queue. `Start` can create a device slot.
   `Passive` uses a target without waking it. `Action` resumes a paused
   session before acting. Choose `CheckedAction` if validation needs the
   active engine or multiple fields. The handler then owns the wake-up
   decision. Reject invalid arguments before changing device state.
3. Implement the operation in the relevant action module. Keep ADB,
   WebDriver, QMP, guest HTTP and x86Sim RPC details inside their drivers.
   [Polling](../src/poll.rs) supplies the backoff for repeated UI reads.
4. Review [Studio metadata](../src/studio/metadata.rs) for redaction,
   activity labels and permission to read during manual control. A passive
   tool is not automatically safe under a hold.
5. Add an explicit [MCP definition](../src/mcp/contract/definitions.rs).
   Declare each successful shape, including alternatives such as discovery
   and execution. Keep logs, screenshots and opaque text raw. The
   [contract tests](../src/mcp/contract/tests.rs) check every advertised tool.
6. To allow a step in `run_matrix`, mark the catalog entry with `matrix`
   for argument decoding alone or `matrix(validate)` for a cross-field check.
   This supplies the public step list and the preflight function. Add a
   valid example to the [matrix tests](../src/fleet/matrix/tests.rs) and
   review the [engine restrictions](../src/fleet/capabilities.rs).

Fleet-level operations such as `sessions`, `start_pair` and `run_matrix`
have their own schemas and dispatch in Fleet. Both Studio and MCP use
`fleet::call_targets` to identify the devices a call can affect.

For an Android control, put the input and transport together in the
[control catalog](../src/android/controls/catalog.rs). The
[input module](../src/android/controls/input.rs) generates the fields
shown in discovery and validates typed arguments and legacy values.
Only the [driver](../src/android/controls.rs) resumes the emulator or
sends a command. Changing a display label must never change input rules.

## Ownership and ordering

- The slot map protects membership. Each runner lock protects one device.
  Release the map and watch locks before waiting for a busy runner.
- The scheduler preserves FIFO order on every target in a matrix. Work on
  unrelated targets can proceed while a matrix waits.
- Check step names and target selection before starting workers. With
  `preflight: true`, also check every argument and engine restriction and
  pin the sessions before running the first step. Otherwise a bad argument
  fails its target at that step, as before. A cached Android UI
  match belongs to one [matrix run](../src/actions/matrix.rs) under the
  target lock. Never retain it across independent agent calls.
- Local sessions close their owned devices on shutdown. A joined client
  sends calls to the owner and leaves the owner's devices running.

## Device group lifecycle

- [Device configurations](../src/fleet/matrix/farm/device.rs) use a single validated
  launch configuration for estimation and execution. Every step is checked
  against its intended engine before the first boot. The plan reads local
  metadata and host counters. The launcher checks actual availability.
- [The lease](../src/fleet/matrix/farm/lease.rs) reserves new names in one
  operation. Regular calls, keep-awake edits and previews skip reserved
  workers. So does the idle monitor, except for ready members of a live group
  that has its own idle delay. The [admission gate](../src/fleet/matrix/farm/admission.rs)
  rechecks physical RAM and Windows commit before each boot. A worker
  retains its reservation through shutdown. Tests may overlap. Boots never
  overlap within a group. An unconfirmed shutdown blocks further admissions.
- A live group publishes successful devices together and transfers them to
  the usual named sessions. Each has a fresh session number. Android writes
  go to disposable overlays. x86Sim profiles remain independent and persistent.
- [Group upload](../src/studio/http/upload.rs) pins the selected sessions,
  checks platform compatibility, stages one bounded temporary file, and runs a
  preflighted install matrix with at most two installers. Its file lifetime
  covers the entire matrix. An error on one device never replays another install.
- The [session list](../src/fleet/sessions.rs) normally reads metadata only.
  An explicit `measure` map and Studio's `/profile` share the same per-fleet
  sampler. Read counters with the fleet and device locks released and check
  session numbers again before publishing the response. Attribute shared
  pages proportionally. Leave missing counters unavailable.

## Edit Studio

[The page template](../studio/index.html) lists the fragments in load order.
Edit markup in `studio/views`, CSS in `studio/styles` and browser code in
`studio/scripts`. Use a whole-line `<!-- include scripts/example.js -->`
directive for a new fragment. Indentation on that line is applied to every
nonempty line of the fragment, including whitespace-sensitive content.

[The build script](../build.rs) embeds the two local fonts and assembles
`studio.html` in Cargo's output directory. Scripts share one classic script
scope. Declare helpers before the code that uses them. The
[device card](../studio/scripts/device-card.js) connects the live view to
the input, inspector and presence controllers. The
[preview controller](../studio/scripts/card-preview.js) owns the current
frame, stale-response checks and cleanup. The
[app controller](../studio/scripts/card-apps.js) tracks which install
and launch can be replayed together. The executable builds and runs
without Node or an asset server.

For new HTTP endpoints, check the method and declared body size before
opening the request body. Use the [bounded reader](../src/studio/http/body.rs)
to reject incomplete JSON, the [managed call path](../src/studio/http/calls.rs)
for device operations and the [shared response headers](../src/studio/http/reply.rs)
for every reply, including frames.

## Verify a change without a phone

Run the same [preflight](../tests/preflight.py) as CI from the repository
root. It uses Python, Node and the Rust toolchain with rustfmt and Clippy.

```sh
python -B tests/preflight.py
```

Formatting, Python unit tests and the Studio suite run before Rust compilation.
Clippy treats warnings as errors. Rust tests use one test thread so child
processes cannot inherit another test's listener. These checks must pass
before the native builds start. Each host also tests SDK selection and APK
packaging with offline fixtures before building its release executable.

For a quick edit, run `node --test tests/studio/device-card.mjs` or
`cargo test --locked fleet::matrix -- --test-threads=1`. The full
`node --test tests/studio.mjs` suite checks for missing and duplicate
fragments. In native CI, `MOBILE_STUDIO_PAGE` points to the compiled page
so the harness also checks byte-for-byte parity.
For transport and scheduling changes, build the executable and run the
mock integrations in [the test workflow](../.github/workflows/test.yml).
The mock Appium benchmark measures scheduling overhead. Device latency
needs a separate hardware run.
