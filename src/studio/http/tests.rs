use super::*;
use super::{
    calls::upload_target,
    reply::{header_policy, meta_csp, studio_csp},
    routes::{page, ACTIVITY_PAGE},
};
use crate::studio::{
    tests::{desk_of, desk_with, events, REFUSED},
    Client, ACTIVITY_MAX, STUDIO,
};
use serde_json::Value;
use std::io::Read;
use std::time::{Duration, Instant};

mod coordination;
mod routes;
mod transport;

/// Serves `route` on a detached thread, which cannot hang a test if an
/// assertion fails. Returns the host and the session token.
fn serve_routes(prefs: &Path, reports: &Path) -> (String, String) {
    let desk = Arc::new(Desk::with_live(Box::new(|_| false)));
    serve_with(prefs, reports, desk)
}

/// `serve_routes` with a given desk. The fleet is empty, so every call
/// that reaches it fails with "has no session".
fn serve_with(prefs: &Path, reports: &Path, desk: Arc<Desk>) -> (String, String) {
    serve_fleet(prefs, reports, desk, Fleet::default())
}

/// `serve_with` with a given fleet. Nobody reads the boot queue, which
/// holds one boot.
fn serve_fleet(prefs: &Path, reports: &Path, desk: Arc<Desk>, fleet: Fleet) -> (String, String) {
    let server = Server::http(("127.0.0.1", 0)).unwrap();
    serve_on(server, prefs, reports, desk, fleet)
}

/// `serve_routes` with the transport limits of the patched tiny_http
/// (third_party/tiny_http/PATCHED.md) set to `timeout` for reads and
/// writes and to `connections` at once, on one HTTP worker.
fn serve_limited(dir: &Path, timeout: Duration, connections: usize) -> (String, String) {
    let server = Server::http(("127.0.0.1", 0)).unwrap();
    server.set_timeouts(Some(timeout), Some(timeout));
    server.set_max_connections(connections);
    let desk = Arc::new(Desk::with_live(Box::new(|_| false)));
    let (prefs, reports) = (dir.join("prefs.json"), dir.join("reports"));
    serve_on(server, &prefs, &reports, desk, Fleet::default())
}

fn serve_on(
    server: Server,
    prefs: &Path,
    reports: &Path,
    desk: Arc<Desk>,
    fleet: Fleet,
) -> (String, String) {
    let host = server.server_addr().to_ip().unwrap().to_string();
    let token = "ab".repeat(24);
    thread::spawn({
        let (host, token) = (host.clone(), token.clone());
        let (prefs, reports) = (prefs.to_owned(), reports.to_owned());
        move || {
            let (boots, _queue) = mpsc::sync_channel(1);
            Router {
                fleet: &fleet,
                token: &token,
                host: &host,
                boots: &boots,
                prefs: &prefs,
                reports: &reports,
                desk: &desk,
            }
            .serve(&server);
        }
    });
    (host, token)
}

/// One request to a test Studio, with its security headers checked.
fn http(
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut req =
        ureq::request(method, &format!("http://{host}{path}")).timeout(Duration::from_secs(30));
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let res = match req.send_string(body) {
        Ok(res) | Err(ureq::Error::Status(_, res)) => res,
        Err(e) => panic!("{e}"),
    };
    let nosniff = res.header("X-Content-Type-Options") == Some("nosniff");
    assert!(nosniff, "security headers on {method} {path}");
    (res.status(), res.into_string().unwrap())
}

/// Serves `route` as Studio does, on `HTTP_WORKERS` detached threads,
/// with one boot worker reading a full-size boot queue.
fn serve_studio(dir: &Path, desk: Arc<Desk>, fleet: Fleet) -> (String, String) {
    let server = Arc::new(Server::http(("127.0.0.1", 0)).unwrap());
    let host = server.server_addr().to_ip().unwrap().to_string();
    let token = "cd".repeat(24);
    let (boots, queue) = mpsc::sync_channel::<Booting>(BOOT_QUEUE);
    thread::spawn({
        let fleet = fleet.clone();
        move || boot_worker(&Mutex::new(queue), &fleet)
    });
    for _ in 0..HTTP_WORKERS {
        let (server, boots) = (server.clone(), boots.clone());
        let (desk, fleet) = (desk.clone(), fleet.clone());
        let (host, token) = (host.clone(), token.clone());
        let (prefs, reports) = (dir.join("prefs.json"), dir.join("reports"));
        thread::spawn(move || {
            Router {
                fleet: &fleet,
                token: &token,
                host: &host,
                boots: &boots,
                prefs: &prefs,
                reports: &reports,
                desk: &desk,
            }
            .serve(&server);
        });
    }
    (host, token)
}

/// Polls `check` every 10 ms for up to 10 s.
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}
