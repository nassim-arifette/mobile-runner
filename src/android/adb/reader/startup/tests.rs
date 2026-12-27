use super::*;
use crate::android::sockets;
use std::io::Write;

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
            ..ReaderStartup::default()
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

#[test]
fn wait_for_android_reader_uses_one_complete_status_as_a_hint() -> Result<()> {
    let (socket, mut peer) = sockets()?;
    socket.set_nonblocking(true)?;
    let mut startup = ReaderStartup::default();
    // Fragments and diagnostics are not readiness signals.
    peer.write_all(b"\x02\x02\0\0\0xx\x01\x05\0\0\0rea")?;
    let wake = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        peer.write_all(b"dy").unwrap();
        peer
    });
    let started = Instant::now();
    startup.wait_for_probe(&socket, started + Duration::from_secs(3))?;
    assert_eq!(startup.output().0, b"ready");
    assert!(started.elapsed() < Duration::from_secs(2));
    let mut peer = wake.join().unwrap();
    // Further output cannot turn the backoff into a busy loop.
    peer.write_all(b"\x01\x01\0\0\0x")?;
    let wake = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        peer.write_all(b"\x03\x01\0\0\0\x07").unwrap();
        peer
    });
    let err = startup
        .wait_for_probe(&socket, Instant::now() + Duration::from_secs(3))
        .unwrap_err();
    assert_eq!(err.downcast_ref::<ReaderExit>().unwrap().status, 7);
    wake.join().unwrap();
    Ok(())
}

#[test]
fn a_silent_reader_still_gets_probes_under_one_deadline() -> Result<()> {
    let (socket, _peer) = sockets()?;
    socket.set_nonblocking(true)?;
    let mut startup = ReaderStartup::default();
    let until = Instant::now() + Duration::from_millis(40);
    startup.wait_for_probe(&socket, until)?;
    assert!(Instant::now() >= until);
    // Control must return to the existing nonblocking instrumentation watcher.
    startup.poll(&socket)?;
    let mut delay = FIRST_PROBE;
    let mut total = Duration::ZERO;
    let mut count = 0;
    while total + delay <= Duration::from_secs(120) {
        count += 1;
        total += delay;
        delay = next_probe(delay);
    }
    assert_eq!(count, 64, "fallback probes for a silent legacy reader");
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
