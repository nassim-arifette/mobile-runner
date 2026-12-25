use super::*;
use crate::android::sockets;
use anyhow::bail;
use std::net::TcpListener;

#[test]
fn prepared_reader_requires_the_same_nonempty_apk() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reader.apk");
    let same_reader =
        |path: &Path, bytes: &[u8]| reader_digest(path).is_some_and(|id| matches_reader(id, bytes));
    assert!(!same_reader(&path, b"signed"));
    std::fs::write(&path, b"")?;
    assert!(!same_reader(&path, b""));
    std::fs::write(&path, b"signed")?;
    assert!(!same_reader(&path, b"edited"));
    assert!(!same_reader(&path, b"sign"));
    assert!(same_reader(&path, b"signed"));
    let oversized = vec![0; 131_073];
    std::fs::write(&path, &oversized)?;
    assert!(!same_reader(&path, &oversized));
    Ok(())
}

#[test]
fn reader_startup_rejects_malformed_and_oversized_frames() -> Result<()> {
    let (socket, _peer) = sockets()?;
    socket.set_nonblocking(true)?;
    for bytes in [
        [3, 0, 0, 0, 0],
        [3, 2, 0, 0, 0],
        [2, 255, 255, 255, 255],
        [9, 0, 0, 0, 0],
    ] {
        let mut status = ReaderStartup {
            bytes: bytes.to_vec(),
            consumed: 0,
        };
        assert!(status.poll(&socket).is_err());
    }
    Ok(())
}

#[test]
fn reader_startup_understands_split_shell_frames_and_redacts_output() -> Result<()> {
    let (socket, mut peer) = sockets()?;
    socket.set_nonblocking(true)?;
    let mut status = ReaderStartup::default();
    status.poll(&socket)?;
    peer.write_all(b"\x01\x03\0\0\0abc\x02\x06\0\0\0sec")?;
    status.poll(&socket)?;
    peer.write_all(b"ret\x03\x01\0\0\0")?;
    status.poll(&socket)?;
    peer.write_all(&[0])?;
    peer.shutdown(std::net::Shutdown::Write)?;
    let until = Instant::now() + Duration::from_secs(2);
    let error = loop {
        if let Err(error) = status.poll(&socket) {
            break format!("{error:#}");
        }
        ensure!(Instant::now() < until, "missed instrumentation exit");
        thread::yield_now();
    };
    assert!(error.contains("shell status 0"), "{error}");
    assert!(!error.contains("abc") && !error.contains("secret"));
    Ok(())
}

fn reader_service(listener: &TcpListener) -> Result<(TcpStream, String)> {
    let until = Instant::now() + Duration::from_secs(4);
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e.into()),
        }
    };
    socket.set_nonblocking(false)?;
    let mut adb = AdbSocket {
        socket,
        deadline: until,
    };
    assert_eq!(adb.message(&mut None)?, "host:transport:emulator-5554");
    adb.socket.write_all(b"OKAY")?;
    let service = adb.message(&mut None)?;
    Ok((adb.socket, service))
}

#[test]
fn reader_startup_only_retries_rejected_socket_connections() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let server = thread::spawn(move || -> Result<()> {
        let (mut shell, service) = reader_service(&listener)?;
        let name = service
            .strip_prefix("shell,v2,raw:am instrument -w -e protocol 2 -e socket ")
            .and_then(|s| s.strip_suffix(" org.mobilerunner.ui/.Reader"))
            .context("missing instrumentation command")?;
        assert!(name.starts_with("mr-ui-"));
        shell.write_all(b"OKAY\x01\x02\0\0\0ok")?;
        let (mut first, service) = reader_service(&listener)?;
        assert_eq!(service, format!("localabstract:{name}"));
        first.write_all(b"FAIL0006closed")?;
        let (mut second, service) = reader_service(&listener)?;
        assert_eq!(service, format!("localabstract:{name}"));
        second.write_all(b"OK")?;
        thread::sleep(Duration::from_millis(120));
        second.write_all(b"AYMU")?;
        thread::sleep(Duration::from_millis(120));
        second.write_all(b"I1")?;
        second.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut query = [0];
        second.read_exact(&mut query)?;
        assert_eq!(query, [1]);
        second.write_all(b"\0\0\0\x04<r/>")?;
        Ok(())
    });
    let mut reader = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), false)?;
    assert_eq!(
        reader.read(Duration::from_secs(2), true)?.as_deref(),
        Some("<r/>")
    );
    server.join().unwrap()
}

#[test]
fn reader_startup_detects_shell_exit_during_stalled_socket_handshake() -> Result<()> {
    for reply in [b"".as_slice(), b"FAIL0010private", b"OKAYMU"] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (done, finished) = std::sync::mpsc::channel();
        let server = thread::spawn(move || -> Result<()> {
            let (mut shell, _) = reader_service(&listener)?;
            shell.write_all(b"OKAY")?;
            let (mut probe, service) = reader_service(&listener)?;
            assert!(service.starts_with("localabstract:mr-ui-"));
            probe.write_all(reply)?;
            thread::sleep(Duration::from_millis(80));
            shell.write_all(b"\x02\x06\0\0\0secret\x03\x01\0\0\0\x07")?;
            // Keep both streams open so only the exit frame can end the wait.
            finished.recv_timeout(Duration::from_secs(6))?;
            assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
            Ok(())
        });
        let start = Instant::now();
        let result = UiReader::connect(port, "emulator-5554", Duration::from_secs(20), false);
        let elapsed = start.elapsed();
        let _ = done.send(());
        server.join().unwrap()?;
        let Err(error) = result else {
            bail!("accepted an incomplete reader handshake");
        };
        let error = format!("{error:#}");
        assert!(elapsed < Duration::from_secs(2), "{reply:?}: {elapsed:?}");
        assert!(error.contains("shell status 7"), "{error}");
        assert!(!error.contains("mr-ui-") && !error.contains("secret"));
        assert!(!error.contains("private") && !error.contains("am instrument"));
    }
    Ok(())
}

#[test]
fn reader_startup_reports_invalid_socket_status_without_replay() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let server = thread::spawn(move || -> Result<()> {
        let (mut shell, _) = reader_service(&listener)?;
        shell.write_all(b"OKAY")?;
        let (mut probe, _) = reader_service(&listener)?;
        probe.write_all(b"????")?;
        Ok(())
    });
    let Err(error) = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), false) else {
        bail!("accepted malformed socket status");
    };
    server.join().unwrap()?;
    let error = format!("{error:#}");
    assert!(error.contains("invalid ADB status"), "{error}");
    assert!(!error.contains("mr-ui-"));
    Ok(())
}

#[test]
fn reader_startup_never_echoes_a_rejected_service() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let server = thread::spawn(move || -> Result<()> {
        let (mut shell, service) = reader_service(&listener)?;
        shell.write_all(format!("FAIL{:04x}{service}", service.len()).as_bytes())?;
        Ok(())
    });
    let Err(error) = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), false) else {
        bail!("accepted rejected instrumentation");
    };
    server.join().unwrap()?;
    let error = format!("{error:#}");
    assert!(
        error.contains("ADB rejected Android UI instrumentation"),
        "{error}"
    );
    assert!(!error.contains("mr-ui-") && !error.contains("am instrument"));
    Ok(())
}

#[test]
fn reader_exit_keeps_fixed_words_and_codes_only() {
    let exit = |status, text: &str| ReaderExit::parse(status, text.as_bytes());
    let slow = exit(
        0,
        "INSTRUMENTATION_RESULT: stage=automation\r\nINSTRUMENTATION_CODE: 1\r\n",
    );
    assert_eq!((slow.stage, slow.code), (Some("automation"), Some(1)));
    assert!(slow.transient());
    assert_eq!(
        slow.to_string(),
        "Android UI instrumentation exited before the reader was ready \
         (shell status 0, reader stopped at automation, result 1)"
    );
    // An older reader prints no stage: a failure is worth one more try.
    assert!(exit(0, "INSTRUMENTATION_CODE: 1").transient());
    let crashed = exit(
        0,
        "INSTRUMENTATION_RESULT: shortMsg=Process crashed.\nINSTRUMENTATION_CODE: 0",
    );
    assert!(crashed.crashed && crashed.transient());
    // A missing reader, a rejected client or a failed `am` stays failed.
    let missing = exit(
        0,
        "INSTRUMENTATION_FAILED: org.mobilerunner.ui/org.mobilerunner.ui.Reader",
    );
    assert!(missing.missing && !missing.transient());
    // As Android 15 prints it, on stderr with exit status 1.
    let missing = exit(
        1,
        "android.util.AndroidException: INSTRUMENTATION_FAILED: \
         org.mobilerunner.ui/org.mobilerunner.ui.Reader\n\tat com.android.commands.am",
    );
    assert!(missing.missing && !missing.transient());
    assert!(missing
        .to_string()
        .ends_with("(shell status 1, reader not installed)"));
    assert!(!exit(
        0,
        "INSTRUMENTATION_RESULT: stage=peer\nINSTRUMENTATION_CODE: 0"
    )
    .transient());
    assert!(!exit(0, "").transient());
    assert!(!exit(7, "INSTRUMENTATION_RESULT: stage=automation").transient());
    // Anything else stays out, a socket name above all.
    let odd = exit(
        0,
        "INSTRUMENTATION_RESULT: stage=mr-ui-0123\nINSTRUMENTATION_CODE: x",
    );
    assert_eq!(
        odd,
        ReaderExit {
            status: 0,
            ..ReaderExit::default()
        }
    );
    assert!(!odd.to_string().contains("mr-ui-"));
}

/// Serves `am instrument` launches and reader probes on `listener` until
/// `launch` says a launch is ready, then greets its probe. Returns the
/// socket names, and the streams that stay open as `am instrument -w` and
/// the reader keep theirs.
fn reader_launches(
    listener: &TcpListener,
    mut launch: impl FnMut(usize, &mut TcpStream) -> Result<bool>,
) -> Result<(Vec<String>, Vec<TcpStream>)> {
    let (mut names, mut open) = (Vec::new(), Vec::new());
    let mut ready = false;
    loop {
        let (mut socket, service) = reader_service(listener)?;
        if let Some(rest) =
            service.strip_prefix("shell,v2,raw:am instrument -w -e protocol 2 -e socket ")
        {
            let name = rest
                .strip_suffix(" org.mobilerunner.ui/.Reader")
                .context("missing reader component")?;
            names.push(name.to_owned());
            ready = launch(names.len(), &mut socket)?;
            // Keep the shell open, as `am instrument -w` does.
            open.push(socket);
        } else if ready && service == format!("localabstract:{}", names.last().unwrap()) {
            socket.write_all(b"OKAYMUI1")?;
            open.push(socket);
            return Ok((names, open));
        } else {
            socket.write_all(b"FAIL0006closed")?;
        }
    }
}

#[test]
fn reader_startup_launches_again_after_a_slow_ui_automation() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let server = thread::spawn(move || {
        reader_launches(&listener, |n, shell| {
            if n == 1 {
                let out = b"INSTRUMENTATION_RESULT: stage=automation\nINSTRUMENTATION_CODE: 1\n";
                let mut reply = b"OKAY\x01".to_vec();
                reply.extend((out.len() as u32).to_le_bytes());
                reply.extend(out);
                reply.extend(b"\x03\x01\0\0\0\0");
                shell.write_all(&reply)?;
                return Ok(false);
            }
            shell.write_all(b"OKAY")?;
            Ok(true)
        })
    });
    let start = Instant::now();
    let reader = UiReader::connect(port, "emulator-5554", Duration::from_secs(20), false)?;
    assert!(reader.data.is_some());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    let (names, _open) = server.join().unwrap()?;
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1], "each launch gets its own socket");
    Ok(())
}

#[test]
fn reader_startup_reports_a_missing_reader_without_launching_again() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || -> Result<()> {
        let (mut shell, _) = reader_service(&listener)?;
        let out = b"INSTRUMENTATION_FAILED: org.mobilerunner.ui/org.mobilerunner.ui.Reader\n";
        let mut reply = b"OKAY\x01".to_vec();
        reply.extend((out.len() as u32).to_le_bytes());
        reply.extend(out);
        reply.extend(b"\x03\x01\0\0\0\0");
        shell.write_all(&reply)?;
        let _ = finished.recv_timeout(Duration::from_secs(6));
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        Ok(())
    });
    let result = UiReader::connect(port, "emulator-5554", Duration::from_secs(20), false);
    let _ = done.send(());
    server.join().unwrap()?;
    let Err(error) = result else {
        bail!("accepted a missing reader");
    };
    let error = format!("{error:#}");
    assert!(error.contains("reader not installed"), "{error}");
    assert!(
        !error.contains("launched") && !error.contains("org.mobilerunner"),
        "{error}"
    );
    Ok(())
}

fn reader_pair() -> Result<(UiReader, TcpStream)> {
    let (socket, server) = sockets()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    server.set_read_timeout(Some(Duration::from_secs(2)))?;
    Ok((
        UiReader {
            pinned: None,
            fast_poll: true,
            taps: false,
            extended: false,
            mut4: false,
            _instrument: AdbSocket {
                socket: socket.try_clone()?,
                deadline,
            },
            data: Some(AdbSocket { socket, deadline }),
        },
        server,
    ))
}

#[test]
fn ui_reader_fetches_new_frames_across_window_changes() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    let timeout = Duration::from_secs(2);
    for expected in [Some("<node/>"), None, Some("<node text=\"Screen · 📱\"/>")] {
        let xml = expected.unwrap_or_default().as_bytes();
        server.write_all(&(xml.len() as u32).to_be_bytes())?;
        server.write_all(xml)?;
        assert_eq!(reader.read(timeout, false)?.as_deref(), expected);
        let mut request = [0];
        server.read_exact(&mut request)?;
        assert_eq!(request, [1]);
    }
    Ok(())
}

#[test]
fn instrumented_taps_require_opt_in_and_never_resend_after_lost_ack() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    let timeout = Duration::from_secs(2);
    assert!(reader.tap(1, 2, timeout).is_err());
    reader.taps = true;
    server.write_all(&[1])?;
    reader.tap(216, 384, timeout)?;
    let mut request = [0; 9];
    server.read_exact(&mut request)?;
    assert_eq!(request, [3, 0, 0, 0, 216, 0, 0, 1, 128]);
    server.shutdown(std::net::Shutdown::Write)?;
    assert!(reader.tap(1, 2, timeout).is_err());
    assert!(reader.tap(1, 2, timeout).is_err());
    server.read_exact(&mut request)?;
    assert_eq!(request, [3, 0, 0, 0, 1, 0, 0, 0, 2]);
    drop(reader);
    assert_eq!(server.read(&mut request)?, 0);
    Ok(())
}

#[test]
fn only_immediate_polls_use_the_negotiated_reader_command() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    for (fast, poll, expected) in [(true, true, 2), (true, false, 1), (false, true, 1)] {
        reader.fast_poll = fast;
        server.write_all(b"\0\0\0\x04<r/>")?;
        assert_eq!(
            reader.read(Duration::from_secs(2), poll)?.as_deref(),
            Some("<r/>")
        );
        let mut request = [0];
        server.read_exact(&mut request)?;
        assert_eq!(request, [expected]);
    }
    Ok(())
}

#[test]
fn ui_reader_rejects_bad_frames_without_reusing_the_stream() -> Result<()> {
    for bad in [b"\0\0".as_slice(), b"\0\0\0\x06abc", b"\xff\xff\xff\xff"] {
        let (mut reader, mut server) = reader_pair()?;
        server.write_all(bad)?;
        server.shutdown(std::net::Shutdown::Write)?;
        let timeout = Duration::from_secs(2);
        assert!(reader.read(timeout, true).is_err());
        assert!(reader
            .read(timeout, false)
            .unwrap_err()
            .to_string()
            .contains("disconnected"));
    }
    Ok(())
}

#[test]
fn instrumented_input_and_exact_wait_roundtrips() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    reader.taps = true;
    reader.extended = true;
    reader.mut4 = true;
    let timeout = Duration::from_secs(2);

    server.write_all(&[1, 1, 1])?;
    reader.swipe(10, 20, 30, 40, 200, timeout)?;
    reader.key(66, timeout)?;
    assert!(reader.type_text("hi", timeout)?);

    let mut swipe_req = [0u8; 21];
    server.read_exact(&mut swipe_req)?;
    assert_eq!(swipe_req[0], 4);
    assert_eq!(i32::from_be_bytes(swipe_req[1..5].try_into().unwrap()), 10);
    assert_eq!(
        i32::from_be_bytes(swipe_req[17..21].try_into().unwrap()),
        200
    );

    let mut key_req = [0u8; 5];
    server.read_exact(&mut key_req)?;
    assert_eq!(key_req[0], 5);
    assert_eq!(i32::from_be_bytes(key_req[1..5].try_into().unwrap()), 66);

    let mut text_req = [0u8; 7];
    server.read_exact(&mut text_req)?;
    assert_eq!(text_req[0], 6);
    assert_eq!(i32::from_be_bytes(text_req[1..5].try_into().unwrap()), 2);
    assert_eq!(&text_req[5..7], b"hi");

    // Event-driven wait and exact tap share the same label encoding.
    let xml = b"<hierarchy><node text=\"Go\"/></hierarchy>";
    server.write_all(&[1])?;
    server.write_all(&(xml.len() as u32).to_be_bytes())?;
    server.write_all(xml)?;
    server.write_all(&[1])?;
    assert_eq!(
        reader.wait_for_exact("Go", Duration::from_secs(1))?,
        Some(String::from_utf8_lossy(xml).into_owned())
    );
    assert!(reader.tap_exact("Go", timeout)?);
    let mut wait_req = [0u8; 11];
    server.read_exact(&mut wait_req)?;
    assert_eq!(wait_req[0], 7);
    assert_eq!(&wait_req[9..11], b"Go");
    let mut tap_exact_req = [0u8; 7];
    server.read_exact(&mut tap_exact_req)?;
    assert_eq!(tap_exact_req[0], 8);
    assert_eq!(&tap_exact_req[5..7], b"Go");
    Ok(())
}

#[test]
fn mut3_never_sends_preview_or_ambiguous_text_commands() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    reader.taps = true;
    reader.extended = true;
    let timeout = Duration::from_secs(2);
    assert!(reader.preview_fast(Some(256), None, timeout)?.is_none());
    assert!(!reader.type_text("Go", timeout)?);
    server.write_all(b"\0\0\0\x04<r/>")?;
    assert_eq!(reader.read(timeout, false)?.as_deref(), Some("<r/>"));
    let mut command = [0];
    server.read_exact(&mut command)?;
    assert_eq!(command, [1]);
    Ok(())
}

#[test]
fn text_can_fall_back_only_before_injection() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    reader.taps = true;
    reader.extended = true;
    reader.mut4 = true;
    let timeout = Duration::from_secs(2);
    server.write_all(&[0, 2, 255])?;
    assert!(!reader.type_text("東京", timeout)?);
    assert!(reader.type_text("東京", timeout).is_err());
    assert!(reader.type_text("東京", timeout).is_err());
    for _ in 0..3 {
        let mut request = [0; 11];
        server.read_exact(&mut request)?;
        assert_eq!(&request[..5], &[6, 0, 0, 0, 6]);
        assert_eq!(&request[5..], "東京".as_bytes());
    }
    Ok(())
}

#[test]
fn preview_requires_a_reference_and_keeps_native_dimensions() -> Result<()> {
    use crate::capture::Frame;
    let (mut reader, mut server) = reader_pair()?;
    reader.taps = true;
    reader.extended = true;
    reader.mut4 = true;
    let timeout = Duration::from_secs(2);
    let png = Frame::Rgb {
        w: 1,
        h: 1,
        rgb: vec![4, 5, 6],
    }
    .png()?;
    server.write_all(&[1])?;
    server.write_all(&1234u64.to_be_bytes())?;
    server.write_all(&2u32.to_be_bytes())?;
    server.write_all(&2u32.to_be_bytes())?;
    server.write_all(&(png.len() as u32).to_be_bytes())?;
    server.write_all(&png)?;
    let Some(Frame::PreviewReady {
        tag,
        native,
        png: actual,
    }) = reader.preview_fast(Some(1), None, timeout)?
    else {
        bail!("missing guest screenshot");
    };
    assert_eq!(native, Some((2, 2)));
    assert_eq!(actual, png);
    let mut request = [0; 14];
    server.read_exact(&mut request)?;
    assert_eq!(&request[..6], &[9, 0, 0, 0, 1, 0]);
    server.write_all(&[0])?;
    assert!(matches!(
        reader.preview_fast(Some(1), Some(&tag), timeout)?,
        Some(Frame::Unchanged)
    ));
    server.read_exact(&mut request)?;
    assert_eq!(request[5], 1);
    assert_eq!(&request[6..], &1234u64.to_be_bytes());
    server.write_all(&[0])?;
    assert!(reader.preview_fast(None, None, timeout).is_err());
    Ok(())
}

#[test]
fn older_apks_keep_their_supported_reader_features() -> Result<()> {
    for (greeting, expected) in [
        (b"MUI1", (false, false, false, false)),
        (b"MUI2", (true, false, false, false)),
        (b"MUT2", (true, true, false, false)),
        (b"MUT3", (true, true, true, false)),
        (b"MUT4", (true, true, true, true)),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = thread::spawn(move || -> Result<_> {
            let (mut shell, service) = reader_service(&listener)?;
            let name = service
                .strip_prefix(
                    "shell,v2,raw:am instrument -w -e protocol 2tap -e preview 1 -e socket ",
                )
                .and_then(|s| s.strip_suffix(" org.mobilerunner.ui/.Reader"))
                .context("missing instrumentation protocol")?;
            shell.write_all(b"OKAY")?;
            let (mut data, service) = reader_service(&listener)?;
            assert_eq!(service, format!("localabstract:{name}"));
            data.write_all(b"OKAY")?;
            data.write_all(greeting)?;
            Ok((shell, data))
        });
        let reader = UiReader::connect(port, "emulator-5554", Duration::from_secs(2), true)?;
        assert_eq!(
            (reader.fast_poll, reader.taps, reader.extended, reader.mut4),
            expected
        );
        let _streams = server.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn broken_reader_is_detected_before_input_and_never_restarts_on_attached_or_paused_devices(
) -> Result<()> {
    let (mut reader, mut other) = reader_pair()?;
    assert!(!reader.disconnected()?);
    other.write_all(b"\0\0\0\x04<r/>")?;
    assert!(!reader.disconnected()?);
    assert_eq!(
        reader.read(Duration::from_secs(2), false)?.as_deref(),
        Some("<r/>")
    );
    other.read_exact(&mut [0])?;
    other.shutdown(std::net::Shutdown::Write)?;
    let until = Instant::now() + Duration::from_secs(2);
    while !reader.disconnected()? {
        ensure!(Instant::now() < until, "Missed a closed reader socket");
        thread::yield_now();
    }
    reader.pinned = Some(ring::digest::digest(&ring::digest::SHA256, b"signed"));
    let mut device = Android::new("emulator-5554".into());
    device.adb_direct = Some(1);
    device.ui_reader = Some(reader);
    for (paused, reason) in [(true, "Paused"), (false, "owned")] {
        device.paused = paused;
        assert!(device
            .reader_request(Duration::from_secs(2))
            .err()
            .unwrap()
            .to_string()
            .contains(reason));
    }
    device.disconnect_reader();
    assert!(device.reader_request(Duration::from_secs(2))?.is_none());
    Ok(())
}

#[test]
fn reconnect_checks_the_original_reader_build_before_launching_once() -> Result<()> {
    for identical in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = thread::spawn(move || -> Result<_> {
            let (mut apk, query) = reader_service(&listener)?;
            assert_eq!(query, format!("shell,v2,raw:{READ_APK}"));
            apk.write_all(b"OKAY\x01\x06\0\0\0")?;
            apk.write_all(if identical { b"signed" } else { b"edited" })?;
            apk.write_all(b"\x03\x01\0\0\0\0")?;
            if !identical {
                return Ok(listener);
            }
            let (mut shell, service) = reader_service(&listener)?;
            assert!(service.starts_with("shell,v2,raw:am instrument -w "));
            let socket = service
                .split(" -e socket ")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap();
            shell.write_all(b"OKAY")?;
            let (mut data, service) = reader_service(&listener)?;
            assert_eq!(service, format!("localabstract:{socket}"));
            data.write_all(b"OKAYMUT4")?;
            data.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut query = [0; 5];
            data.read_exact(&mut query)?;
            assert_eq!(query, [8, 0, 0, 0, 3]);
            let mut label = [0; 3];
            data.read_exact(&mut label)?;
            assert_eq!(&label, "点".as_bytes());
            data.write_all(&[1])?;
            Ok(listener)
        });
        let apk = ring::digest::digest(&ring::digest::SHA256, b"signed");
        let probe = UiReader::replacement(
            port,
            "emulator-5554",
            Instant::now() + Duration::from_secs(3),
            apk,
            true,
        );
        if identical {
            let mut reader = probe?;
            assert_eq!(reader.pinned.unwrap().as_ref(), apk.as_ref());
            assert!(reader.tap_exact("点", Duration::from_secs(2))?);
        } else {
            assert!(probe.err().unwrap().to_string().contains("APK changed"));
        }
        let listener = server.join().unwrap()?;
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
    Ok(())
}

#[test]
fn lost_tap_acknowledgement_is_never_replayed_during_recovery() -> Result<()> {
    let (mut reader, mut server) = reader_pair()?;
    reader.pinned = Some(ring::digest::digest(&ring::digest::SHA256, b"signed"));
    reader.taps = true;
    reader.extended = true;
    let mut device = Android::new("emulator-5554".into());
    device.ui_reader = Some(reader);
    let worker = thread::spawn(move || -> Result<_> {
        let mut bytes = [0; 6];
        server.read_exact(&mut bytes)?;
        assert_eq!(&bytes, b"\x08\0\0\0\x01x");
        server.shutdown(std::net::Shutdown::Write)?;
        Ok(server)
    });
    let error = device.tap_element("x").unwrap_err();
    assert!(error.to_string().contains("delivery unknown"));
    drop(device);
    assert_eq!(worker.join().unwrap()?.read(&mut [0])?, 0);
    Ok(())
}

#[test]
fn only_transport_loss_can_retry_a_passive_reader_query() -> Result<()> {
    for wait in [false, true] {
        for malformed in [false, true] {
            let (mut reader, mut other) = reader_pair()?;
            reader.extended = true;
            reader.pinned = Some(ring::digest::digest(&ring::digest::SHA256, b"signed"));
            let mut device = Android::new("emulator-5554".into());
            device.adb_direct = Some(1);
            device.ui_reader = Some(reader);
            if malformed {
                other.write_all(&[0xff; 4])?;
            }
            other.shutdown(std::net::Shutdown::Write)?;
            let error = if wait {
                device
                    .wait_for_fast("界", Duration::from_secs(2))
                    .unwrap_err()
            } else {
                device.source().unwrap_err()
            };
            // Only a lost connection can reach the ownership check.
            assert_eq!(
                error.to_string().contains("owned emulator"),
                !malformed,
                "{error:#}"
            );
        }
    }
    let (mut reader, _other) = reader_pair()?;
    reader.pinned = Some(ring::digest::digest(&ring::digest::SHA256, b"signed"));
    reader.data = None;
    for (kind, expected) in [
        (ErrorKind::ConnectionAborted, true),
        (ErrorKind::UnexpectedEof, true),
        (ErrorKind::BrokenPipe, true),
        (ErrorKind::TimedOut, false),
        (ErrorKind::InvalidData, false),
    ] {
        let err = anyhow::Error::from(std::io::Error::from(kind)).context("read observation");
        assert_eq!(reader.lost_during_read(&err), expected);
    }
    Ok(())
}
