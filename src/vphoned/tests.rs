//! Exercise the client over a scripted TCP bridge without a running iPhone.

use super::{Client, Endpoint};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn closed_worker_never_contacts_a_reused_bridge() -> Result<()> {
    use std::process::Command;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut client = Client::new(Endpoint::Tcp(listener.local_addr()?));
    #[cfg(windows)]
    let mut child = Command::new("powershell.exe")
        .args([
            "-NonInteractive",
            "-NoProfile",
            "-Command",
            "$null = [Console]::ReadLine()",
        ])
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    #[cfg(target_os = "linux")]
    let mut child = Command::new("cat")
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    client.bind_worker(&child)?;
    let clone = client.clone();
    clone.ensure_alive()?;
    drop(child.stdin.take());
    child.wait()?;
    assert!(clone.ensure_alive().is_err());
    let error = client
        .rpc("apps.list", json!({}), Duration::from_secs(1))
        .unwrap_err();
    assert!(error.to_string().contains("launcher exited"));
    listener.set_nonblocking(true)?;
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

fn scripted_guest(
    replies: Vec<(&'static str, Value)>,
) -> Result<(Client, thread::JoinHandle<Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;

    let server = thread::spawn(move || -> Result<()> {
        let mut list_params = json!({"limit":1000});
        for (method, reply) in replies {
            let (mut s, _) = listener.accept()?;
            s.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut line = Vec::new();
            let mut b = [0u8; 1];
            while !line.ends_with(b"\n") {
                s.read_exact(&mut b)?;
                line.push(b[0]);
            }
            assert_eq!(line, b"CONNECT 1339\n");
            s.write_all(b"OK 1339\n")?;
            s.flush()?;

            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                s.read_exact(&mut b)?;
                head.push(b[0]);
            }
            let head_str = String::from_utf8(head)?;
            let len: usize = head_str
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .unwrap()
                .trim()
                .parse()?;
            let mut body = vec![0u8; len];
            s.read_exact(&mut body)?;
            if method == "PUT" {
                assert!(head_str.starts_with("PUT /v1/files/content?path="));
                assert_eq!(body, b"FAKE-IPA-BYTES");
            } else {
                assert!(head_str.starts_with("POST /v1/rpc HTTP/1.1"));
                let v: Value = serde_json::from_slice(&body)?;
                assert_eq!(v["method"], method);
                if method == "screen.unlock" {
                    assert_eq!(v["params"], json!({}));
                } else if method == "apps.list" {
                    assert_eq!(v["params"], list_params);
                    if let Some(cursor) = reply["result"].get("next_cursor") {
                        list_params["cursor"] = cursor.clone();
                    }
                }
            }
            if reply.is_null() {
                continue; // Request arrived, but the reply was lost.
            }
            let resp = reply.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                resp.len(),
                resp
            );
            s.write_all(response.as_bytes())?;
            s.flush()?;
        }
        Ok(())
    });
    Ok((Client::new(Endpoint::Tcp(addr)), server))
}

fn app_guest(pages: Vec<Value>) -> Result<(Client, thread::JoinHandle<Result<()>>)> {
    scripted_guest(
        pages
            .into_iter()
            .map(|page| ("apps.list", json!({"id":1, "result":page})))
            .collect(),
    )
}

#[test]
fn keep_alive_reuses_the_bridge_and_rechecks_after_lock_or_launch_failure() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let server = thread::spawn(move || -> Result<()> {
        let (mut socket, _) = listener.accept()?;
        drop(listener);
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(socket.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        assert_eq!(line, "CONNECT 1339\n");
        socket.write_all(b"OK 1339\n")?;
        let awake = json!({"locked":false,"screen_off":false});
        let replies = [
            ("screen.unlock", awake.clone()),
            ("apps.launch", json!({"frontmost_verified":true,"pid":101})),
            ("apps.launch", json!({"frontmost_verified":true,"pid":102})),
            ("input.button", json!({})),
            ("screen.unlock", awake.clone()),
            ("apps.launch", json!({"frontmost_verified":false})),
            ("screen.unlock", awake),
            ("apps.launch", json!({"frontmost_verified":true,"pid":103})),
            ("ui.tap_element", Value::Null),
        ];
        for (expected, reply) in replies {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                assert_ne!(reader.read_until(b'\n', &mut head)?, 0);
            }
            let headers = std::str::from_utf8(&head)?;
            assert!(headers.contains("Connection: keep-alive"));
            let len: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()?;
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body)?;
            let request: Value = serde_json::from_slice(&body)?;
            assert_eq!(request["method"], expected);
            if reply.is_null() {
                break;
            }
            let response = json!({"id":1,"result":reply}).to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}", response.len(), response)?;
        }
        Ok(())
    });
    let client = Client::new(Endpoint::Tcp(addr));
    assert_eq!(client.launch("dev.example.one", true)?["pid"], 101);
    assert_eq!(client.clone().launch("dev.example.two", true)?["pid"], 102);
    client.button("power")?;
    assert!(client.launch("dev.example.three", true).is_err());
    assert_eq!(client.launch("dev.example.four", true)?["pid"], 103);
    let lost = client.tap_label("Save λ").unwrap_err();
    assert!(format!("{lost:#}").contains("incomplete HTTP response headers"));
    server.join().unwrap()?;
    Ok(())
}

#[test]
fn lost_rpc_reply_allows_retrying_only_observations() {
    let reset = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
    for method in [
        "apps.list",
        "ui.tree",
        "processes.list",
        "ui.wait",
        "logs.syslog",
    ] {
        assert!(super::retryable_read(method, &reset));
    }
    for method in [
        "apps.launch",
        "screen.unlock",
        "input.paste",
        "ui.tap_element",
        "future.tool",
    ] {
        assert!(!super::retryable_read(method, &reset));
    }
}

#[test]
fn app_list_fits_259_apps_in_one_call_and_preserves_legacy_replies() -> Result<()> {
    let apps: Vec<_> = (0..259)
        .map(|i| json!({"bundle_id":format!("app{i:03}")}))
        .collect();
    for reply in [
        json!({"apps":apps,"count":259,"total":259,"truncated":false}),
        json!({"apps":[]}),
        json!({"apps":[],"truncated":false,"next_cursor":null}),
        json!({"applications":[{"bundle_id":"demo"}],"legacy":true}),
        json!([{"bundle_id":"old"}]),
    ] {
        let (client, server) = app_guest(vec![reply.clone()])?;
        assert_eq!(client.list_apps()?, reply);
        server.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn app_list_passes_opaque_cursors_and_keeps_distinct_paths() -> Result<()> {
    let a = json!({"bundle_id":"same","path":"/a"});
    let b = json!({"bundle_id":"same","path":"/b"});
    let (client, server) = app_guest(vec![
        json!({"apps":[a],"count":1,"total":2,"truncated":true,"next_cursor":" opaque:/+A= "}),
        json!({"apps":[b],"count":1,"total":2,"truncated":false}),
    ])?;
    assert_eq!(
        client.list_apps()?,
        json!({"apps":[a,b],"count":2,"total":2,"truncated":false})
    );
    server.join().unwrap()?;
    Ok(())
}

#[test]
fn app_list_rejects_bad_cursors_and_inconsistent_pages() -> Result<()> {
    let reject = |pages, reason: &str| -> Result<()> {
        let (client, server) = app_guest(pages)?;
        let error = client.list_apps().unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
        server.join().unwrap()?;
        Ok(())
    };
    let mut first = json!({"apps":[{"bundle_id":"a"}],"total":3,"truncated":true});
    reject(vec![first.clone()], "missing next_cursor")?;
    for bad in [
        Value::Null,
        json!(42),
        json!(""),
        json!(" "),
        json!("x".repeat(4097)),
    ] {
        first["next_cursor"] = bad;
        reject(vec![first.clone()], "invalid next_cursor")?;
    }
    first["next_cursor"] = json!("c1");
    reject(vec![first.clone(), first.clone()], "repeated next_cursor")?;
    for last in [
        json!({"apps":[{"bundle_id":"b"}],"total":2,"truncated":false}),
        json!({"apps":[{"bundle_id":"b"}],"total":3,"truncated":false}),
        json!({"apps":[{"bundle_id":"a"},{"bundle_id":"b"}],"total":3,"truncated":false}),
    ] {
        reject(vec![first.clone(), last], "changed during pagination")?;
    }
    first["count"] = json!(2);
    reject(vec![first], "inconsistent page count")?;
    Ok(())
}

#[test]
fn app_list_bounds_pages_and_combined_http_bytes() -> Result<()> {
    let pages = (0..10).map(|i| json!({
        "apps":[{"bundle_id":format!("app{i}")}],"total":11,"truncated":true,"next_cursor":i.to_string()
    })).collect();
    let (client, server) = app_guest(pages)?;
    assert!(client
        .list_apps()
        .unwrap_err()
        .to_string()
        .contains("10-page budget"));
    server.join().unwrap()?;

    let first = json!({"apps":[{"bundle_id":"a"}],"total":2,"truncated":true,"next_cursor":"b"});
    let budget = json!({"id":1,"result":first}).to_string().len() + 4;
    let (client, server) = app_guest(vec![
        first,
        json!({"apps":[{"bundle_id":"b"}],"total":2,"truncated":false}),
    ])?;
    let error = client.list_apps_bounded(budget).unwrap_err();
    assert!(format!("{error:#}").contains("remaining budget of 4 bytes"));
    server.join().unwrap()?;
    Ok(())
}

#[test]
fn managed_launch_requires_confirmed_screen_and_does_not_replay() -> Result<()> {
    let awake = json!({"id":1,"result":{
        "was_locked":true,"was_screen_off":true,"locked":false,"screen_off":false
    }});
    let (client, server) = scripted_guest(vec![
        (
            "screen.unlock",
            json!({"id":1,"result":{"locked":true,"screen_off":false}}),
        ),
        (
            "screen.unlock",
            json!({"id":1,"result":{"locked":false,"screen_off":true}}),
        ),
        ("screen.unlock", json!({"id":1,"result":{"locked":false}})),
        (
            "screen.unlock",
            json!({"id":1,"error":{"message":"unknown method"}}),
        ),
        ("screen.unlock", Value::Null),
        ("screen.unlock", awake.clone()),
        ("apps.launch", Value::Null),
        ("screen.unlock", awake),
        (
            "apps.launch",
            json!({"id":1,"result":{"frontmost_verified":true,"pid":447}}),
        ),
    ])?;
    assert!(client.launch("bad id", true).is_err());
    for expected in [
        "still locked",
        "still off",
        "did not confirm",
        "unknown method",
        "waiting for vphoned response to screen.unlock",
        "waiting for vphoned response to apps.launch",
    ] {
        let err = client.launch("dev.example.demo", true).unwrap_err();
        assert!(format!("{err:#}").contains(expected), "{err:#}");
    }
    assert_eq!(client.launch("dev.example.demo", true)?["pid"], 447);
    server.join().unwrap()?;
    Ok(())
}

#[test]
fn native_vphoned_tcp_upload_and_rpc() -> Result<()> {
    let (client, server) = scripted_guest(vec![
        ("PUT", json!({"ok":true})),
        ("apps.install", json!({"id":1,"result":{"ok":true}})),
        (
            "apps.launch",
            json!({"id":1,"result":{"frontmost_verified":true,"pid":448}}),
        ),
        (
            "apps.launch",
            json!({"id":1,"result":{"frontmost_verified":false,"pid":449}}),
        ),
        (
            "logs.syslog",
            json!({"id":1,"result":{"truncated":true,"entries":[
                {"date":"2026-01-01 11:12:13","level":"info","subsystem":"demo","category":"user","message":"hi"},
                {"subsystem":"other","message":"unrelated"}
            ]}}),
        ),
    ])?;

    let dir = tempfile::tempdir()?;
    let ipa = dir.path().join("demo.ipa");
    std::fs::write(&ipa, b"FAKE-IPA-BYTES")?;

    let inst = client.install_ipa(&ipa)?;
    assert_eq!(inst["ok"], true);
    let launched = client.launch("dev.example.demo", false)?;
    assert_eq!(launched["pid"], 448);
    assert!(client.launch("dev.example.stalled", false).is_err());

    let logs = client.app_logs("Demo", Some("demo"), 1)?;
    assert_eq!(logs["count"], 1);
    assert_eq!(logs["truncated"], true);
    assert_eq!(logs["lines"], json!(["11:12:13 info demo/user: hi"]));
    server.join().unwrap()?;
    Ok(())
}
