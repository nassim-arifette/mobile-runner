//! Shared, device-free fixtures for the activity desk and HTTP integration tests.

use super::*;

mod control;
mod feed;

pub(super) const REFUSED: &str =
    "pixel-1 is under manual control in Studio. Retry after the user hands it back.";

/// A desk on which exactly `targets` have sessions.
pub(super) fn desk_with(targets: &'static [&'static str]) -> Arc<Desk> {
    Arc::new(Desk::with_live(Box::new(move |t| targets.contains(&t))))
}

fn done() -> Result<Reply> {
    Ok(Reply::Text(r#"{"done":true}"#.into()))
}

/// Admits and finishes one call, as `/call` does.
fn record(
    desk: &Arc<Desk>,
    actor: Option<&str>,
    name: &str,
    args: Value,
    result: Result<Reply>,
) -> Result<(), String> {
    let ticket = desk.admit(actor.map(str::to_owned), Info::new(name, &args))?;
    let _ = ticket.finish(result);
    Ok(())
}

pub(super) fn events(desk: &Desk) -> Vec<Value> {
    desk.activity(0, ACTIVITY_MAX)["events"]
        .as_array()
        .unwrap()
        .clone()
}

fn summaries(desk: &Desk) -> Vec<String> {
    events(desk)
        .iter()
        .map(|e| e["summary"].as_str().unwrap().to_owned())
        .collect()
}

/// Sessions with fixed targets and devices.
struct Fixed {
    live: &'static [&'static str],
    devices: &'static [(&'static str, &'static str)],
}

impl Sessions for Fixed {
    fn live(&self, target: &str) -> bool {
        self.live.contains(&target)
    }
    fn devices(&self, target: &str) -> Vec<String> {
        let found = self.devices.iter().filter(|(t, _)| *t == target);
        found.map(|(_, device)| (*device).to_owned()).collect()
    }
    fn session_id(&self, _: &str) -> Option<u64> {
        None
    }
}

pub(super) fn desk_of(
    live: &'static [&'static str],
    devices: &'static [(&'static str, &'static str)],
) -> Arc<Desk> {
    Arc::new(Desk::with_sessions(Box::new(Fixed { live, devices })))
}
