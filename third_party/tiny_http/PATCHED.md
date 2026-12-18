# Patched tiny_http 0.12.0

This directory is tiny_http 0.12.0 from crates.io, the latest release, with the
changes below. The root `Cargo.toml` selects it with
`[patch.crates-io] tiny_http = { path = "third_party/tiny_http" }`, so
`Cargo.lock` lists tiny_http without a registry source or checksum. Every
change is marked `PATCH(mobile-runner)` in the code.

Studio (`src/studio.rs`) is the only user. Before these changes, one request to
Studio's loopback port, even an unauthenticated one, could abort the process.

## Changes

1. **Unread bodies discarded by the connection, through a fixed buffer**
   (`src/util/equal_reader.rs`, `src/request.rs`, `src/client.rs`,
   `src/util/mod.rs`). When a request body that declares a `Content-Length`
   over 1024 bytes (or any length with `Expect: 100-continue`) was dropped
   unread, upstream's `EqualReader` destructor allocated `vec![0; remaining]`
   and read it on the thread that dropped the request. A request declaring
   1 TiB and answered without reading its body (for example a 403) therefore
   aborted the process with "memory allocation failed", and a client that
   declared a body and sent nothing held that thread, one of the
   application's HTTP workers, until it disconnected. Now:
   - the destructor reads nothing. It hands the body's reader and the number
     of bytes left, as an `Unread`, over the reader's existing
     `last_read_signal` channel, which upstream created but never read;
   - `src/request.rs` keeps that channel's receiver in a new `body_drain`
     field, and `src/client.rs` takes it when it builds the request. Before it
     reads the next request on the same connection, the connection's own
     thread waits on it, which lasts no longer than upstream's own wait for
     the stream, and calls `Unread::discard`. That reads the rest through a
     fixed 8 KiB stack buffer, and only if at most 512 MiB (`MAX_DRAIN`) is
     left. The limit is above Studio's largest body, a 256 MiB upload, so a
     refused upload is still discarded and its client reads the answer;
   - if more is left, or a read fails, or the client closes first, nothing
     more is read and the connection is closed, so the rest of the body is
     never parsed as the next request. A client still sending more than
     512 MiB that the server does not read may see a reset instead of the
     response;
   - after the last request of a connection (`Connection: close`, HTTP/1.0),
     the connection still discards that request's unread body before it
     closes, as upstream's destructor did, so the client reads the answer
     instead of a reset.

   The HTTP workers that answer requests (Studio's `incoming_requests` loop)
   therefore never wait for a body they did not read. Only the connection's
   thread does, which tiny_http starts for every connection anyway. A body
   that a worker does read (Studio reads one only after the token check)
   still occupies that worker while it arrives, for at most one read timeout
   between two bytes (change 4). Once such a read has failed or timed out,
   the rest of the body is not discarded: the connection closes after the
   answer (change 4).

2. **Bounded request heads** (`src/client.rs`). Upstream buffered the request
   line and header lines without limit. Now:
   - a request line longer than 8 KiB (`MAX_LINE_LEN`, CRLF excluded) gets
     `414 URI Too Long`;
   - a header line longer than 8 KiB, more than 100 header lines
     (`MAX_HEADERS`), or header lines over 64 KiB together (`MAX_HEADERS_LEN`,
     CRLFs included) get `431 Request Header Fields Too Large`.

   In each case the connection is closed and the rest of the head is not read.
   `read_next_line` returns `Ok(None)` as soon as a line is known to be too
   long: at its 8193rd byte, unless that byte is a CR that the next byte could
   end. `ReadError::HeadTooLarge` carries the status code.

   The answer reaches a client that stops sending where the server stops
   reading, as Studio's tests do. A client that goes on sending the rest of an
   over-long head may get a connection reset instead, because the server
   closes with bytes unread, as with upstream's `400` for a malformed request.

3. **Lints** (`src/lib.rs`). `#![allow(warnings, clippy::all,
   clippy::pedantic)]` replaces upstream's `#![deny(rust_2018_idioms)]`. A path
   dependency's warnings are not capped like a registry dependency's, and this
   old code must not fail builds that use newer compilers or `-D warnings`.
   `#![forbid(unsafe_code)]` is kept.

4. **Deadlines, a connection limit, one request at a time per connection**
   (`src/lib.rs`, `src/client.rs`, `src/connection.rs`, `src/request.rs`,
   `src/util/refined_tcp_stream.rs`, `src/util/sequential.rs`). Upstream had
   no timeouts and no limit: a client that stalled inside a head or a body, or
   never read its answers, held a thread for as long as it stayed connected,
   and every connection got a thread of its own. Now (`Limits` in
   `src/lib.rs`):
   - every accepted socket gets a read and a write timeout, 30 seconds by
     default (`DEFAULT_TIMEOUT`, `Server::set_timeouts`). A read or write
     that waits longer for the client fails. Each timeout bounds one read or
     one write, not a whole body or answer;
   - a request head must arrive whole within the read timeout of its first
     byte (`head_deadline` in `src/client.rs`), so a head sent one byte at a
     time is cut too. A read inside a head that has to wait for the client
     waits at most until that deadline: the socket's read timeout is lowered
     to the time left (`limit_read_to_deadline`, through
     `RefinedTcpStream::set_read_timeout` and `Connection::set_read_timeout`;
     `SequentialReader::get_mut` reaches the socket), and a byte read after
     the deadline fails the head instead of completing it. The read timeout
     is restored once the head is read, for the body and for the wait for the
     next request. A head that stops coming or takes too long gets
     `408 Request Timeout`, at its deadline, and the connection closes.
     Upstream's 408 branch only knew `TimedOut`, which Windows reports; Unix
     reports `WouldBlock`, so both count now (`is_timeout`);
   - a connection that stays idle for the read timeout between requests
     (no byte of a next request) closes without an answer
     (`ReadError::Idle`), so no stray `408` can be read by a client as the
     answer to the request it sends next;
   - a read or a write that fails, a timeout included, marks the connection
     as failed (`RefinedTcpStream::failed`, shared by its reading and its
     writing half). Further reads then fail at once, and the connection
     reads no further request, even one already in its buffer, and discards
     no body: it closes after the answer in progress. Winsock leaves a
     socket whose receive timed out in an indeterminate state, so it is not
     read again;
   - a body read that times out therefore fails in the application, which
     still answers it (Studio: `400`), and the connection closes without a
     second wait to discard the rest. A body of at most 1024 bytes, without
     `Expect: 100-continue`, is read by tiny_http before the request is
     dispatched (upstream's buffering in `src/request.rs`); if it stalls, the
     connection answers `408` instead.
     The discard of an unread body (change 1) that times out closes the
     connection too;
   - a write that fails also shuts the socket down
     (`RefinedTcpStream::close_on_error`), so the rest of the answer fails at
     once instead of each write waiting for the timeout again. A client that
     never reads holds a worker for one write timeout, then loses its
     connection. One that reads a little at a time, slower than the answer
     is written, can hold the worker longer: each write waits at most one
     write timeout, and nothing bounds the whole answer;
   - each connection reads its next request only once the previous one has
     been answered (the accept loop waits on `with_notify_sender`, as
     upstream already did for HTTPS). A connection therefore holds at most
     one request and one worker at a time, pipelined requests are served one
     after the other (still in order), and the queue of requests holds at
     most one per connection. The idle timeout above only runs while no
     request of that connection is being answered, so a long Studio `/call`
     never times out its connection;
   - at most 100 connections are served at once (`MAX_CONNECTIONS`,
     `Server::set_max_connections`). Further connections wait in the listen
     backlog until one ends, instead of each getting a thread. A queued
     connection can complete its handshake and then time out on the client's
     side before it is served. Each served connection holds two file
     descriptors (the socket and its duplicate), so 100 of them take 200 of
     macOS's default soft limit of 256, which leaves 56 for the listener, the
     standard streams, device tools, subprocess pipes and files. The cap
     bounds what connections can take; it does not guarantee descriptors for
     the rest of the process. The limits on real runners are not verified;
   - a failed `accept` (no file descriptor left, a connection reset before
     it was accepted) is skipped after 50 ms. Upstream pushed the error to
     the request queue, which ended the `incoming_requests` loop of the
     application thread that received it, and stopped accepting connections
     for good. Duplicating an accepted socket (`Stream::try_clone`) no longer
     panics the accept thread when it fails, and is skipped after 50 ms as
     well. Both errors go to `log::error!`, and mobile-runner installs no
     logger, so they are not shown;
   - a notification that a request was answered no longer panics the thread
     that answers when the connection has already ended (`ok()` instead of
     `unwrap()` in `src/request.rs`).

5. **Request bodies need a `Content-Length`** (`src/client.rs`). A request
   with a `Transfer-Encoding` header, whatever its value (`identity`
   included), gets `411 Length Required` before its body is read, and the
   connection closes. Upstream decoded chunked bodies with `chunked_transfer`
   1.5, whose chunk-size line has no length limit, and left the rest of a
   chunked body that the application did not read to be parsed as the next
   request. This also rules out a request with both headers. The `411`
   reaches a client that waits for an answer after the head; one that goes
   on sending its body may see a connection reset instead, as with the head
   limits of change 2. Studio's page and agents send bodies whose length is
   known (strings, files, JSON bytes), which carry a `Content-Length`; a
   client that streams a body of unknown length is refused.

6. **HTTP/2 and later refused before a request exists** (`src/client.rs`).
   Upstream parsed a request line such as `GET / HTTP/2.0`, or the HTTP/2
   preface `PRI * HTTP/2.0`, into a request, which holds the connection's
   next writer, then answered `505` through another writer, which waits
   until the one before it is dropped: the connection's thread waited for
   itself forever. With change 4 it also kept one of the 100 connection
   slots, even after the client left, and socket timeouts cannot end a wait
   on a channel. Now `read` checks the version right after the request line
   (`ReadError::VersionNotSupported`), before a request or its writer
   exists, and `next` answers `505 HTTP Version Not Supported` through the
   connection's next writer. The rest of the head is not read and the
   connection closes, with the same delivery caveat as change 2.

7. **Every accepted connection is read at once** (`src/util/task_pool.rs`).
   Upstream's pool queued a task, here a connection, whenever a thread was
   idle (`waiting_tasks > 0`). An idle thread counts as waiting until it
   wakes up and takes the lock, so a burst of connections could all be
   queued for one idle thread, and the ones it did not take waited, unread
   and with no timeout running, until a thread was free, which a connection
   that a browser keeps busy may never make. Now a task is queued only while
   more threads are idle than tasks are queued (`waiting_tasks >
   queue.len()`, both under the `todo` lock), and otherwise gets a new
   thread. A new thread is started with `thread::Builder::spawn`: upstream's
   `thread::spawn` panicked, on the accept thread, when the system could not
   start one. The connection is then dropped, which closes it and frees its
   slot, and the error goes to `log::error!`.

## Removed from the crates.io package

The package's `tests/`, `benches/`, `examples/`, `.github/`, `Cargo.lock`,
`Cargo.toml.orig`, `CHANGELOG.md`, `.cargo-checksum.json`,
`.cargo_vcs_info.json`, `.gitattributes` and `.gitignore` are not copied. As a
path dependency outside the workspace members, the crate is built without its
own tests, so its `[dev-dependencies]` are not resolved. `Cargo.toml` (the
normalized manifest from crates.io), `README.md`, `LICENSE-MIT` and
`LICENSE-APACHE` are unchanged.

## Not changed, and what remains

- The timeouts bound how long the peer may stay silent, not the total time
  of a body or an answer: a client that sends a byte of body just often
  enough holds the worker reading it (after Studio's token check), or the
  connection thread discarding it (up to 512 MiB, no token needed), for as
  long as it keeps that up, and one that reads an answer just fast enough
  holds the worker writing it. With at most 100 connections served at once,
  local processes can therefore still make new connections wait, but they
  can no longer start threads without bound, or hold a worker for more than
  one write timeout by not reading at all.
- Dropping a `Server` does not end its connections promptly. A connection
  thread waiting for the answer to a request still in the queue keeps the
  queue, and its slot, alive, and upstream's `Server::drop` wakes the accept
  thread by connecting to the server itself. Studio never drops its server
  while the process runs (`Studio::run` serves until the process exits, and
  the tests' servers live on detached threads), so this is not changed. An
  application that drops a `Server` with connections open must not rely on
  their prompt cleanup.
- TLS (the `ssl-*` features, off in mobile-runner) would still be
  negotiated on the accept thread.
- An idle connection is closed after the read timeout. A pooled client
  that sends a request at that very moment can see the connection close
  under it; ureq (Studio's joined agents) checks a pooled connection before
  it reuses it and sends the request again if the first write fails, but
  not a POST whose body was already sent. The window is the time between
  that check and the server's close.
- Pipelined requests are no longer parsed while an earlier answer is being
  written (change 4). Upstream's tests `network.rs`
  `responses_reordered` (it waits for the second request before answering
  the first, and now waits forever) and the four `promptness.rs`
  `prompt_pipelining` tests check that, and fail against this copy by
  design. Browsers and Studio's agents do not pipeline.
- Chunked request bodies are refused (change 5), not decoded.
- A body dropped before a `100 Continue` was sent is discarded like any
  other: the connection waits for it, now at most one read timeout at a
  time, or for the client to close, as upstream's destructor did.

## Tests

In `src/studio.rs`, against Studio's real routes on a real server:

- `studio::tests::http_server_bounds_unread_bodies_and_request_heads` covers
  the 1 TiB body (with upstream tiny_http it aborts the test process), every
  head limit just over and exactly at its bound (a request line and a header
  line of 8 KiB, 100 header lines, header lines of exactly 64 KiB), and the
  `411` for a chunked body. Complete over-limit requests (`414`, `431` for a
  long line and for 101 headers, `411` with its chunked body, `505` for
  `HTTP/2.0` and for the HTTP/2 preface), each followed by another request,
  get at most one status line, the expected one: the request after them is
  never answered, and a reset is accepted;
- `studio::tests::http_server_refuses_http_2_and_frees_the_connection`
  allows one connection: `GET / HTTP/2.0`, `POST` with `HTTP/3.0` and the
  HTTP/2 preface each get `505`, then `GET /` is served on the freed slot
  (with the previous copy, the first one never gets an answer);
- `studio::tests::http_server_deadlines_bound_idle_stalled_and_unread_connections`
  runs a server with 300 ms timeouts and Studio's routes on one worker: idle
  connections, also after an answer, close without a `408`; a stalled head
  gets `408`; a head sent one byte every 50 ms is cut; a stalled body read
  by the worker frees it (`400`, then `GET /` answers); a stalled unread
  body closes its connection; a client that pipelines 32 `GET /`, reads one
  byte and stops reading holds the only worker for about one write timeout
  and gets fewer than half of the pages. Its receive buffer is kept small
  on Unix (Linux lets a loopback one grow to 32 MB, which holds every page),
  and it reads nothing until the write timeout is surely over;
- `studio::tests::http_server_waits_one_read_timeout_for_a_head_or_a_body`
  (1 s timeouts): a stalled authorized `PUT /prefs` body gets `400` within
  1.5 s (the previous copy took two timeouts, 2.03 s), and a head whose last
  line starts at 850 ms and ends at 1450 ms gets `408` within 1.5 s (the
  previous copy served it, `200`);
- `studio::tests::http_server_reads_every_connection_of_a_burst` opens 16,
  40 and 90 idle connections at once, then sends a request on each, the
  last opened first: each is answered within 5 s;
- `studio::tests::http_server_serves_a_bounded_number_of_connections` sets
  2 connections, each answered before the next connects: a third waits
  until one of them ends, then is served;
- `studio::tests::unread_bodies_hold_no_http_worker_and_uploads_get_their_answer`
  holds more stalled bodies than Studio has HTTP workers, with and without
  the token, and checks that Studio still answers; then it sends 8 MiB
  uploads: refused before their body is read, read whole, and read whole
  after `Expect: 100-continue`, each answered with Studio's message on a
  connection that goes on.

Upstream's own `tests/` (copied to a scratch crate, with `0.0.0.0` replaced by
`127.0.0.1` for Windows) pass against this copy, including `Expect:
100-continue`, except the five pipelining tests named above, which fail by
design. Its `prompt_responses::chunked` test passes: the `411` comes at once.

The task pool (change 7) was checked in a scratch crate with upstream's and
this copy's `task_pool.rs`, 20 bursts of 12 tasks that each hold their
thread until all 12 run: with upstream's, in 3 of the 20 bursts only 4 of
the 12 tasks started within 2 s; with this copy's, all 12 always did. On Windows, Studio's burst test
above also passes against the previous copy, where the race did not show.

## Updating

Copy the new release over `src/`, `Cargo.toml` and the license files. Apply the
`PATCH(mobile-runner)` changes again, unless upstream has fixed them. If no
change is left, remove the `[patch.crates-io]` entry and this directory.
