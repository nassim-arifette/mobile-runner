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
| Concurrent work | [Scheduler](../src/mcp/scheduler.rs) | Bound pending calls and boots, preserve order on overlapping targets. |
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
   session before acting.
3. Implement the operation in the relevant action module. Keep ADB,
   WebDriver, QMP, guest HTTP and x86Sim RPC details inside their drivers.
   [Polling](../src/poll.rs) supplies the backoff for repeated UI reads.
4. Review [Studio metadata](../src/studio/metadata.rs) for redaction,
   activity labels and permission to read during manual control. A passive
   tool is not automatically safe under a hold.
5. Test the public schema and error paths. If a tool is allowed in
   `run_matrix`, update [matrix validation](../src/fleet/matrix.rs) and
   test its behavior under partial failure.

Fleet-level operations such as `sessions`, `start_pair` and `run_matrix`
have their own schemas and dispatch in Fleet. Both Studio and MCP use
`fleet::call_targets` to identify the devices a call can affect.

## Ownership and ordering

- The slot map protects membership. Each runner lock protects one device.
  Release the map and watch locks before waiting for a busy runner.
- The scheduler preserves FIFO order on every target in a matrix. Work on
  unrelated targets can proceed while a matrix waits.
- Validate all matrix steps before starting workers. A cached Android UI
  match belongs to one [matrix run](../src/actions/matrix.rs) under the
  target lock. Never retain it across independent agent calls.
- Local sessions close their owned devices on shutdown. A joined client
  sends calls to the owner and leaves the owner's devices running.

## Edit Studio

[The page template](../studio/index.html) lists the fragments in load order.
Edit markup in `studio/views`, CSS in `studio/styles` and browser code in
`studio/scripts`. Use a whole-line `<!-- include scripts/example.js -->`
directive for a new fragment. Indentation on that line is applied to every
nonempty line of the fragment, including whitespace-sensitive content.

[The build script](../build.rs) embeds the two local fonts and assembles
`studio.html` in Cargo's output directory. Scripts share one classic script
scope. Declare helpers before the code that uses them. The device card
owns the live view and passes it to separate input, inspector and presence
controllers. No Node installation or asset server is required to build or
run the executable.

## Verify a change without a phone

Run these checks from the repository root. The Rust suite uses a single
test thread so child processes cannot inherit another test's listener.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked -- --test-threads=1
node --test tests/studio.mjs
```

The Node harness runs independently of Cargo. In CI, `MOBILE_STUDIO_PAGE`
points to the compiled page so the harness also checks byte-for-byte parity.
For transport and scheduling changes, build the executable and run the
mock integrations in [the test workflow](../.github/workflows/test.yml).
The mock Appium benchmark measures scheduling overhead. Device latency
needs a separate hardware run.
