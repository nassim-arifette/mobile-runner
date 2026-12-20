use super::*;
use std::io::{ErrorKind, Write};

/// Sends one raw HTTP/1.0 request, so no client normalizes the path, and
/// reads until the server ends the connection (`until_closed`: a reset
/// after the answer counts as the end).
fn raw(host: &str, request: &str) -> (u16, String, Vec<u8>) {
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let (response, _) = until_closed(&mut stream);
    let end = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no answer: {}", String::from_utf8_lossy(&response)));
    let head = String::from_utf8(response[..end].to_vec()).unwrap();
    let status = head[9..12].parse().unwrap();
    (status, head, response[end + 4..].to_vec())
}

/// Sends a whole request, and more after it, in one piece, then reads
/// until the server ends the connection, and returns the status lines
/// it sent. A server that closes with bytes of the request unread may
/// reset the connection, which can drop its answer, so the list may be
/// empty.
fn status_lines(host: &str, request: &str) -> Vec<String> {
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    // The server may close before it has read all of it.
    let _ = stream.write_all(request.as_bytes());
    let (response, _) = until_closed(&mut stream);
    String::from_utf8_lossy(&response)
        .lines()
        .filter(|line| line.starts_with("HTTP/"))
        .map(str::to_owned)
        .collect()
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md). Upstream, a
/// request declaring a huge body that was answered without reading it
/// made the server allocate the declared length and abort the process,
/// which would fail this test, and request heads had no size limit.
#[test]
fn http_server_bounds_unread_bodies_and_request_heads() {
    let dir = tempfile::tempdir().unwrap();
    let (prefs, reports) = (dir.path().join("prefs.json"), dir.path().join("reports"));
    let (host, token) = serve_routes(&prefs, &reports);
    let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
    // 1 TiB declared and never sent, by a client that hangs up at once.
    let huge = "Content-Length: 1099511627776\r\n";
    let refused = format!("POST /call HTTP/1.1\r\nHost: {host}\r\n{huge}\r\n");
    let mut gone = std::net::TcpStream::connect(&host).unwrap();
    gone.write_all(refused.as_bytes()).unwrap();
    drop(gone);
    // Refused (403) or unrouted (404), it is answered, then the server
    // closes the keep-alive connection instead of waiting for the body.
    assert_eq!(raw(&host, &refused).0, 403);
    let unrouted = format!("POST /nope HTTP/1.1\r\n{auth}{huge}\r\n");
    assert_eq!(raw(&host, &unrouted).0, 404);
    // A small unread body is discarded and the connection goes on.
    let body = "x".repeat(4096);
    let two = format!(
        "POST /nope HTTP/1.1\r\n{auth}Content-Length: 4096\r\n\r\n{body}\
         GET /nope HTTP/1.1\r\n{auth}Connection: close\r\n\r\n"
    );
    let (status, _, rest) = raw(&host, &two);
    assert_eq!(status, 404);
    let next = String::from_utf8(rest).unwrap();
    assert!(next.starts_with("HTTP/1.1 404 "), "{next}");
    // Request heads are bounded: 8 KiB per line, 100 header lines of
    // 64 KiB in all. Each request below ends where the server stops
    // reading, so no unread byte resets the connection before the answer:
    // a line is refused at its 8193rd byte, the header lines once the
    // line that passes a limit has been read.
    const LINE: usize = 8 * 1024;
    const HEADERS: usize = 64 * 1024;
    let long = |start: &str, len: usize| format!("{start}{}", "a".repeat(len - start.len()));
    assert_eq!(raw(&host, &long("GET /", LINE + 1)).0, 414);
    let head = format!("GET /nope HTTP/1.0\r\nHost: {host}\r\n");
    let line = long("X-Big: ", LINE + 1);
    assert_eq!(raw(&host, &format!("{head}{line}")).0, 431);
    let many = "X-N: 1\r\n".repeat(100);
    assert_eq!(raw(&host, &format!("{head}{many}")).0, 431);
    let big = format!("{}\r\n", long("X-Big: ", 8000)).repeat(9);
    assert_eq!(raw(&host, &format!("{head}{big}")).0, 431);
    // At the limits, the request reaches Studio, which wants the token: a
    // request line and a header line of 8 KiB, 100 header lines, and
    // header lines of exactly 64 KiB with their CRLFs.
    let request_line = long("GET /", LINE - " HTTP/1.0".len()) + " HTTP/1.0";
    assert_eq!(request_line.len(), LINE);
    let edge = format!("{request_line}\r\nHost: {host}\r\n\r\n");
    assert_eq!(raw(&host, &edge).0, 403);
    let line = long("X-Big: ", LINE);
    let edge = format!("{head}{line}\r\n{}\r\n", "X-N: 1\r\n".repeat(98));
    assert_eq!(raw(&host, &edge).0, 403);
    let lines = format!("{}\r\n", long("X-Big: ", 8000)).repeat(8);
    let used = head.len() - "GET /nope HTTP/1.0\r\n".len() + lines.len();
    let last = |len: usize| format!("{}\r\n", long("X-Last: ", len));
    let full = format!("{head}{lines}{}", last(HEADERS - used - 2));
    assert_eq!(full.len() - "GET /nope HTTP/1.0\r\n".len(), HEADERS);
    assert_eq!(raw(&host, &format!("{full}\r\n")).0, 403);
    let over = format!("{head}{lines}{}", last(HEADERS - used - 1));
    assert_eq!(raw(&host, &over).0, 431);
    // Request bodies need a Content-Length: a chunked one is refused
    // before it is read, and the connection closes.
    let chunked = format!("POST /call HTTP/1.1\r\n{auth}Transfer-Encoding: chunked\r\n\r\n");
    assert_eq!(raw(&host, &chunked).0, 411);
    // Whole requests over a limit, a chunked body, and a request for
    // HTTP/2, each sent at once with another request after it: the
    // server answers the first (unless it resets the connection, as it
    // may with bytes unread) and never reads the second as a request.
    let next = format!("GET /nope HTTP/1.1\r\n{auth}\r\n");
    let host_line = format!("Host: {host}\r\n");
    for (request, status) in [
        (
            format!("{} HTTP/1.1\r\n{host_line}\r\n", long("GET /", LINE + 100)),
            "414",
        ),
        (
            format!("{head}{line}x\r\n\r\n", line = long("X-Big: ", LINE)),
            "431",
        ),
        (format!("{head}{}\r\n", "X-N: 1\r\n".repeat(101)), "431"),
        (format!("{chunked}5\r\nhello\r\n0\r\n\r\n"), "411"),
        (format!("GET / HTTP/2.0\r\n{host_line}\r\n"), "505"),
        ("PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_owned(), "505"),
    ] {
        let lines = status_lines(&host, &format!("{request}{next}"));
        let first_line = request.lines().next().unwrap_or_default();
        let what = &first_line[..first_line.len().min(40)];
        assert!(lines.len() <= 1, "{what}: {lines:?}");
        if let Some(line) = lines.first() {
            assert!(
                line.starts_with(&format!("HTTP/1.1 {status} ")),
                "{what}: {line}"
            );
        }
    }
    // The server still answers.
    let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
    assert_eq!(raw(&host, &page).0, 200);
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md): a request for
/// HTTP/2.0 or later gets `505` and its connection closes. Upstream wrote
/// the `505` through a second writer that waited for the request's own,
/// so the connection's thread waited for itself forever, and with a
/// connection limit its slot was never freed. Here the limit is 1.
#[test]
fn http_server_refuses_http_2_and_frees_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (host, _) = serve_limited(dir.path(), Duration::from_secs(20), 1);
    let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
    for request in [
        format!("GET / HTTP/2.0\r\nHost: {host}\r\n\r\n"),
        format!("POST /call HTTP/3.0\r\nHost: {host}\r\nContent-Length: 2\r\n\r\n{{}}"),
        // The preface of a client that speaks HTTP/2 without asking.
        "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_owned(),
    ] {
        let (status, _, body) = raw(&host, &request);
        assert_eq!(status, 505, "{}", request.lines().next().unwrap());
        assert_eq!(
            String::from_utf8(body).unwrap(),
            "This server only supports HTTP versions 1.0 and 1.1"
        );
        // The only connection slot is free again.
        assert_eq!(raw(&host, &page).0, 200);
    }
}

/// Reads one response whose body has a `Content-Length` (or none, as a
/// `100 Continue`), byte by byte, so that the next one stays unread.
fn answer(stream: &mut std::net::TcpStream) -> (u16, String) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .map_or(0, |len| len.trim().parse().unwrap());
    let mut body = vec![0; len];
    stream.read_exact(&mut body).unwrap();
    (
        head[9..12].parse().unwrap(),
        String::from_utf8(body).unwrap(),
    )
}

#[test]
fn rejected_headers_never_invite_the_client_to_send_a_body() {
    let dir = tempfile::tempdir().unwrap();
    let desk = desk_with(&[]);
    let (host, token) = serve_with(&dir.path().join("prefs.json"), dir.path(), desk.clone());
    // Admission must not mask malformed requests with a 503.
    let running: Vec<_> = (0..CALLS_MAX)
        .map(|_| CallSlot::take(&desk).unwrap())
        .collect();
    // Send only headers. Asking for the reader would send an interim 100,
    // then tie up a worker until the client supplied the body.
    for (method, path, length, status) in [
        ("POST", "/control", 1025, 400),
        ("POST", "/keep-awake", 1025, 400),
        ("POST", "/profile", 1025, 400),
        ("POST", "/preview", 2049, 400),
        ("PUT", "/prefs", 65537, 400),
        ("POST", "/x86sim", 128 * 1024 + 1, 400),
        ("POST", "/call", 1024 * 1024 + 1, 400),
        ("POST", "/upload", 256 * 1024 * 1024 + 1, 400),
        ("DELETE", "/control", 42, 405),
        ("DELETE", "/keep-awake", 42, 405),
        ("DELETE", "/prefs", 42, 405),
    ] {
        let mut stream = std::net::TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Mobile-Token: {token}\r\n\
             Origin: http://{host}\r\nContent-Type: application/json\r\n\
             Expect: 100-continue\r\nContent-Length: {length}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        assert_eq!(answer(&mut stream).0, status, "{method} {path}");
    }
    assert!(events(&desk).is_empty());
    drop(running);
    assert_eq!(desk.calls.load(Ordering::Acquire), 0);
}

#[test]
fn truncated_json_cannot_commit_a_valid_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let prefs = dir.path().join("prefs.json");
    let desk = desk_with(&["pixel-λ"]);
    let (host, token) = serve_with(&prefs, dir.path(), desk.clone());
    for (method, path, body) in [
        (
            "POST",
            "/control",
            r#"{"target":"pixel-λ","owner":"human"}"#,
        ),
        ("PUT", "/prefs", r#"{"theme":"dark"}"#),
        ("POST", "/call", r#"{"name":"sessions"}"#),
    ] {
        let mut stream = std::net::TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Mobile-Token: {token}\r\n\
             Expect: 100-continue\r\nContent-Length: 512\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        assert_eq!(answer(&mut stream).0, 100);
        stream.write_all(body.as_bytes()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(answer(&mut stream).0, 400, "{path}");
    }
    assert!(!prefs.exists());
    assert_eq!(desk.held()["held"], json!([]));
    assert!(events(&desk).is_empty());
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md): the
/// connection that carries an unread body discards it, not the HTTP
/// worker that answered. Requests that declare a body and never send it
/// hold no worker, with or without the token. A refused upload of
/// several MiB still gets its answer, and an upload is read whole, with
/// or without `Expect: 100-continue`.
#[test]
fn unread_bodies_hold_no_http_worker_and_uploads_get_their_answer() {
    let dir = tempfile::tempdir().unwrap();
    let fleet = Fleet::default();
    let desk = Arc::new(Desk::new(fleet.clone()));
    let (host, token) = serve_studio(dir.path(), desk, fleet);
    let connect = || {
        let stream = std::net::TcpStream::connect(&host).unwrap();
        let timeout = Some(Duration::from_secs(10));
        stream.set_read_timeout(timeout).unwrap();
        stream.set_write_timeout(timeout).unwrap();
        stream
    };
    let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
    // More stalled requests than HTTP workers, each answered at once.
    let stalled: Vec<_> = (0..=HTTP_WORKERS)
        .flat_map(|_| {
            let refused = format!("POST /call HTTP/1.1\r\nHost: {host}\r\n");
            let unrouted = format!("POST /nope HTTP/1.1\r\n{auth}");
            [(refused, 403), (unrouted, 404)]
        })
        .map(|(head, status)| {
            let mut stream = connect();
            let request = format!("{head}Content-Length: 65536\r\n\r\n");
            stream.write_all(request.as_bytes()).unwrap();
            assert_eq!(answer(&mut stream).0, status, "{head}");
            stream
        })
        .collect();
    let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
    assert_eq!(raw(&host, &page).0, 200);
    drop(stalled);

    const SIZE: usize = 8 << 20;
    let chunk = vec![b'P'; 64 * 1024];
    let upload = |ext: &str, expect: bool| {
        let mut stream = connect();
        let expect_line = if expect {
            "Expect: 100-continue\r\n"
        } else {
            ""
        };
        let request = format!(
            "POST /upload HTTP/1.1\r\n{auth}X-Mobile-Target: pixel-1\r\n\
             X-Mobile-Ext: {ext}\r\n{expect_line}Content-Length: {SIZE}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).unwrap();
        if expect {
            assert_eq!(answer(&mut stream), (100, String::new()));
        }
        for _ in 0..SIZE / chunk.len() {
            stream.write_all(&chunk).unwrap();
        }
        let reply = answer(&mut stream);
        // The connection goes on.
        let next = format!("GET /nope HTTP/1.1\r\n{auth}\r\n");
        stream.write_all(next.as_bytes()).unwrap();
        assert_eq!(answer(&mut stream), (404, String::new()));
        reply
    };
    // Refused before its body is read, it is still answered.
    let refused = (400, "Only .apk or .ipa files are supported".to_owned());
    assert_eq!(upload("zip", false), refused);
    // Read whole, it fails as a two-byte upload does, on the empty fleet.
    let headers = [
        ("X-Mobile-Token", token.as_str()),
        ("X-Mobile-Target", "pixel-1"),
    ];
    let small = http(&host, "POST", "/upload", &headers, "PK");
    assert_eq!(small.0, 400);
    assert_eq!(upload("apk", false), small);
    assert_eq!(upload("apk", true), small);
}

/// Reads from `stream` until the server ends the connection, and returns
/// what it sent and how long that took. A reset counts as the end.
fn until_closed(stream: &mut std::net::TcpStream) -> (Vec<u8>, Duration) {
    let start = Instant::now();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut received = Vec::new();
    let mut buf = [0; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => received.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => {
                let ended = [ErrorKind::ConnectionReset, ErrorKind::ConnectionAborted];
                assert!(ended.contains(&e.kind()), "the connection stayed open: {e}");
                break;
            }
        }
    }
    (received, start.elapsed())
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md): reads and
/// writes time out, a request head must arrive within the read timeout,
/// and a connection carries one request at a time. A client that stalls
/// at any point, or never reads, holds a thread for about one timeout,
/// and never Studio's only HTTP worker for longer. Here the timeout is
/// 300 ms; Studio uses tiny_http's 30 s.
#[test]
fn http_server_deadlines_bound_idle_stalled_and_unread_connections() {
    let dir = tempfile::tempdir().unwrap();
    let timeout = Duration::from_millis(300);
    let (host, token) = serve_limited(dir.path(), timeout, 100);
    let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
    let connect = || {
        let stream = std::net::TcpStream::connect(&host).unwrap();
        let limit = Some(Duration::from_secs(10));
        stream.set_read_timeout(limit).unwrap();
        stream.set_write_timeout(limit).unwrap();
        stream
    };
    // Progress, not the exact bound: see
    // `http_server_waits_one_read_timeout_for_a_head_or_a_body`.
    let bounded = |took: Duration, what: &str| {
        assert!(took < Duration::from_secs(5), "{what} stayed open {took:?}");
    };
    let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");

    // An idle connection closes without an answer, also after a request
    // on it was answered: no stray 408 that a client could read as the
    // answer to its next request.
    let (sent, took) = until_closed(&mut connect());
    assert!(sent.is_empty(), "{}", String::from_utf8_lossy(&sent));
    bounded(took, "an idle connection");
    let mut kept = connect();
    kept.write_all(format!("GET /nope HTTP/1.1\r\n{auth}\r\n").as_bytes())
        .unwrap();
    assert_eq!(answer(&mut kept).0, 404);
    let (sent, took) = until_closed(&mut kept);
    assert!(sent.is_empty(), "{}", String::from_utf8_lossy(&sent));
    bounded(took, "an idle keep-alive connection");

    // A head that stops coming gets 408.
    let mut partial = connect();
    partial.write_all(b"GET / HTTP/1.1\r\nHost: ").unwrap();
    let (sent, took) = until_closed(&mut partial);
    assert!(
        sent.starts_with(b"HTTP/1.1 408 "),
        "{}",
        String::from_utf8_lossy(&sent)
    );
    bounded(took, "a partial head");

    // A head sent one byte at a time, each well within the read
    // timeout, is cut once it has taken longer than the timeout in all.
    let mut drip = connect();
    drip.write_all(b"GET / HTTP/1.1\r\nX-Slow: ").unwrap();
    let dripping = thread::spawn({
        let mut drip = drip.try_clone().unwrap();
        move || {
            for _ in 0..200 {
                thread::sleep(Duration::from_millis(50));
                if drip.write_all(b"a").is_err() {
                    break;
                }
            }
        }
    });
    let (_, took) = until_closed(&mut drip);
    bounded(took, "a dripping head");
    dripping.join().unwrap();

    // A body that stops coming frees Studio's only HTTP worker, which
    // reads it for an authorized request (/prefs), and the connection
    // closes, as does one whose unread body (403, no token) stops coming.
    let mut stalled = connect();
    let put = format!("PUT /prefs HTTP/1.1\r\n{auth}Content-Length: 4096\r\n\r\n{{");
    stalled.write_all(put.as_bytes()).unwrap();
    let (sent, took) = until_closed(&mut stalled);
    assert!(
        sent.starts_with(b"HTTP/1.1 400 "),
        "{}",
        String::from_utf8_lossy(&sent)
    );
    bounded(took, "a stalled body");
    assert_eq!(raw(&host, &page).0, 200);
    let mut unread = connect();
    let refused = format!("POST /call HTTP/1.1\r\nHost: {host}\r\nContent-Length: 65536\r\n\r\n");
    unread.write_all(refused.as_bytes()).unwrap();
    let (sent, took) = until_closed(&mut unread);
    assert!(
        sent.starts_with(b"HTTP/1.1 403 "),
        "{}",
        String::from_utf8_lossy(&sent)
    );
    bounded(took, "a stalled unread body");

    // A client that asks for the page again and again and stops reading
    // holds the worker for one write timeout, then loses its connection:
    // the requests it sent after are not served. It reads one byte, so
    // the worker is writing to it before the probe is sent, and asks for
    // more pages than socket buffers can hold. Linux lets a loopback
    // receive buffer grow to 32 MB (WSL), which holds all 32 pages, so
    // there the client keeps its receive buffer small. Where one page
    // fits in the buffers (Linux), the probe is served between two pages
    // (tiny_http reads the next request on a connection only once the
    // last is answered) and the worker waits for the client only after
    // it, so the client reads nothing until that wait is surely over.
    let mut deaf = connect();
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let size: libc::c_int = 64 * 1024;
        // SAFETY: `size` outlives the call and its length is passed.
        let set = unsafe {
            libc::setsockopt(
                deaf.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&size as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    }
    let count = 32;
    let pages = format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").repeat(count);
    deaf.write_all(pages.as_bytes()).unwrap();
    deaf.read_exact(&mut [0]).unwrap();
    let start = Instant::now();
    assert_eq!(raw(&host, &page).0, 200);
    bounded(start.elapsed(), "a client that never reads");
    thread::sleep(4 * timeout);
    let (sent, _) = until_closed(&mut deaf);
    assert!(
        sent.len() < count / 2 * PAGE.len(),
        "{} bytes ({} pages) reached a client that stopped reading",
        sent.len(),
        sent.len() / PAGE.len()
    );

    // The server still answers.
    assert_eq!(raw(&host, &page).0, 200);
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md): a request
/// head is cut at its deadline, one read timeout after its first byte,
/// even when a read starts just before it, and a byte that comes after
/// it does not complete the head. A body read that times out ends the
/// connection after the answer, without a second wait to discard the
/// rest. Here the timeout is 1 s.
#[test]
fn http_server_waits_one_read_timeout_for_a_head_or_a_body() {
    let dir = tempfile::tempdir().unwrap();
    let timeout = Duration::from_secs(1);
    let (host, token) = serve_limited(dir.path(), timeout, 100);
    let auth = format!("Host: {host}\r\nX-Mobile-Token: {token}\r\n");
    // Sends `parts` at the given times from the start, then waits.
    let send = |parts: Vec<(u64, String)>| {
        let mut stream = std::net::TcpStream::connect(&host).unwrap();
        let mut writer = stream.try_clone().unwrap();
        let start = Instant::now();
        let sending = thread::spawn(move || {
            for (at, part) in parts {
                thread::sleep(Duration::from_millis(at).saturating_sub(start.elapsed()));
                if writer.write_all(part.as_bytes()).is_err() {
                    break;
                }
            }
        });
        let (sent, _) = until_closed(&mut stream);
        let took = start.elapsed();
        sending.join().unwrap();
        (String::from_utf8_lossy(&sent).into_owned(), took)
    };
    let most = Duration::from_millis(1500);

    // A body that stops coming, read by the route (`/prefs`, with the
    // token): `400` after one timeout, and the connection closes. Before,
    // the connection then waited another timeout to discard the rest.
    let put = format!("PUT /prefs HTTP/1.1\r\n{auth}Content-Length: 4096\r\n\r\n{{");
    let (sent, took) = send(vec![(0, put)]);
    assert!(
        sent.starts_with("HTTP/1.1 400 "),
        "{}",
        &sent[..sent.len().min(40)]
    );
    assert!(took < most, "a stalled body was cut after {took:?}");

    // The last line of the head starts at 850 ms and ends at 1450 ms.
    // Upstream's check before each read let that read wait a whole
    // timeout: the head completed and the page was served.
    let (sent, took) = send(vec![
        (0, format!("GET / HTTP/1.0\r\nHost: {host}\r\n")),
        (850, "\r".to_owned()),
        (1450, "\n".to_owned()),
    ]);
    assert!(
        sent.starts_with("HTTP/1.1 408 "),
        "{}",
        &sent[..sent.len().min(40)]
    );
    assert!(took < most, "a late head was cut after {took:?}");
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md): every
/// connection of a burst gets a thread that reads it. Upstream's task
/// pool could queue several connections of a burst for one idle thread;
/// the ones it did not take stayed unread while the others stayed open.
#[test]
fn http_server_reads_every_connection_of_a_burst() {
    let dir = tempfile::tempdir().unwrap();
    let (host, token) = serve_limited(dir.path(), Duration::from_secs(20), 100);
    let request = format!("GET /nope HTTP/1.1\r\nHost: {host}\r\nX-Mobile-Token: {token}\r\n\r\n");
    // Each burst is larger than the number of threads the earlier ones
    // left idle.
    for size in [16, 40, 90] {
        // Idle connections, each held open by the thread that reads it.
        let mut burst: Vec<_> = (0..size)
            .map(|_| std::net::TcpStream::connect(&host).unwrap())
            .collect();
        for (n, stream) in burst.iter_mut().enumerate().rev() {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            assert_eq!(answer(stream).0, 404, "connection {n} of the burst");
        }
    }
}

/// tiny_http is patched (third_party/tiny_http/PATCHED.md): past
/// `set_max_connections` connections, a new one waits in the listen
/// backlog until one ends, instead of getting a thread of its own.
#[test]
fn http_server_serves_a_bounded_number_of_connections() {
    let dir = tempfile::tempdir().unwrap();
    let (host, token) = serve_limited(dir.path(), Duration::from_secs(20), 2);
    // Two connections that the server serves: each had an answer.
    let request = format!("GET /nope HTTP/1.1\r\nHost: {host}\r\nX-Mobile-Token: {token}\r\n\r\n");
    let served = || {
        let mut stream = std::net::TcpStream::connect(&host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        assert_eq!(answer(&mut stream).0, 404);
        stream
    };
    let first = served();
    let second = served();
    let mut third = std::net::TcpStream::connect(&host).unwrap();
    let page = format!("GET / HTTP/1.0\r\nHost: {host}\r\n\r\n");
    third.write_all(page.as_bytes()).unwrap();
    third
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut byte = [0];
    let waiting = third.read(&mut byte).unwrap_err();
    assert!(
        matches!(waiting.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        "{waiting}"
    );
    drop(first);
    let (sent, took) = until_closed(&mut third);
    let start = String::from_utf8_lossy(&sent[..sent.len().min(64)]).into_owned();
    assert!(sent.starts_with(b"HTTP/1.0 200 "), "{start}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    drop(second);
}

#[test]
fn evidence_route_serves_only_report_files() {
    let dir = tempfile::tempdir().unwrap();
    let reports = dir.path().join("reports");
    let run = reports.join("run-k3Jx9_a-Z");
    std::fs::create_dir_all(&run).unwrap();
    let png = b"\x89PNG\r\n\x1a\n\0IEND\xaeB\x60\x82".to_vec();
    std::fs::write(run.join("target-1.png"), &png).unwrap();
    std::fs::write(run.join("target-1.log"), "Unicode ✓\n").unwrap();
    std::fs::write(run.join("report.json"), br#"{"schema":1}"#).unwrap();
    std::fs::write(dir.path().join("secret.txt"), "private").unwrap();
    let (host, token) = serve_routes(&dir.path().join("prefs.json"), &reports);
    let get = |method: &str, path: &str, host_header: &str, token: &str| {
        let request = format!(
            "{method} {path} HTTP/1.0\r\nHost: {host_header}\r\nX-Mobile-Token: {token}\r\nConnection: close\r\n\r\n"
        );
        raw(&host, &request)
    };
    let ok = |path: &str| get("GET", path, &host, &token);
    let header = |head: &str, line: &str| head.lines().any(|l| l == line);
    for (file, mime, body) in [
        ("target-1.png", "image/png", png.clone()),
        (
            "target-1.log",
            "text/plain; charset=utf-8",
            "Unicode ✓\n".into(),
        ),
        (
            "report.json",
            "application/json",
            br#"{"schema":1}"#.to_vec(),
        ),
    ] {
        let (status, head, bytes) = ok(&format!("/evidence/run-k3Jx9_a-Z/{file}"));
        assert_eq!((status, bytes), (200, body), "{file}");
        assert!(header(&head, &format!("Content-Type: {mime}")), "{head}");
        assert!(header(&head, "X-Content-Type-Options: nosniff"), "{head}");
        assert!(header(&head, "Cache-Control: no-store"), "{head}");
    }
    // Host and token checks come first, as on every other route.
    let path = "/evidence/run-k3Jx9_a-Z/target-1.png";
    assert_eq!(get("GET", path, &host, "").0, 403);
    assert_eq!(get("GET", path, &host, &"0".repeat(48)).0, 403);
    assert_eq!(get("GET", path, "attacker.example", &token).0, 403);
    assert_eq!(get("GET", path, "localhost", &token).0, 403);
    // Every refusal is the same empty 404.
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let (status, _, body) = get(method, path, &host, &token);
        assert_eq!((status, body.len()), (404, 0), "{method}");
    }
    let absolute = format!("http://{host}{path}");
    for path in [
        "/evidence",
        "/evidence/",
        "/evidence/run-k3Jx9_a-Z",
        "/evidence/run-k3Jx9_a-Z/",
        "/evidence/run-k3Jx9_a-Z/missing.png",
        "/evidence/run-k3Jx9_a-Z/../../secret.txt",
        "/evidence/../secret.txt",
        "/evidence/run-k3Jx9_a-Z/..%2F..%2Fsecret.txt",
        "/evidence/%2e%2e/%2e%2e/secret.txt",
        "/evidence/run-k3Jx9_a-Z/..\\..\\secret.txt",
        "/evidence/run-k3Jx9_a-Z/target-1.png/",
        "/evidence/run-k3Jx9_a-Z/target-1.png?download=1",
        "/evidence/run-k3Jx9_a-Z//target-1.png",
        "/evidence//etc/passwd",
        "/evidence/run-k3Jx9_a-Z/C:%5Csecret.txt",
        "/evidence/run-k3Jx9_a-Z/.hidden.json",
        "/evidence/run-k3Jx9_a-Z/target-1.html",
        "/Evidence/run-k3Jx9_a-Z/target-1.png",
        absolute.as_str(),
    ] {
        let (status, _, body) = ok(path);
        assert_eq!((status, body.len()), (404, 0), "{path}");
    }
}
