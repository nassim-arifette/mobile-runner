//! Search a single session. Each gesture needs a fresh successful observation.
use super::{tools::Swipe, Reply, Runner};
use crate::{
    snapshot::{self, Probe, Snapshot},
    tool_error::invalid,
};
use anyhow::{ensure, Context, Result};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ScrollUntil {
    /// Match any visible row using the same exact criteria as snapshot.
    selector: snapshot::Filter,
    #[serde(flatten)]
    gesture: Swipe,
    /// Maximum gestures, default 5. Zero inspects the current screen only.
    #[schemars(range(min = 0, max = 20))]
    max_swipes: Option<u8>,
    /// Total search budget, default 10000 ms. No new gesture starts past it.
    #[schemars(range(min = 0, max = 60000))]
    timeout_ms: Option<u32>,
}

struct Screen {
    snapshot: Value,
    observation: Value,
}

impl Screen {
    fn read(runner: &mut Runner, page: &Snapshot) -> Result<Self> {
        let mut snapshot = runner.inspect(page)?;
        let observation = snapshot
            .as_object_mut()
            .and_then(|v| v.remove("observation"))
            .context("missing scroll observation")?;
        ensure!(
            observation["screen_tag"].is_string(),
            "missing scroll screen tag"
        );
        Ok(Self {
            snapshot,
            observation,
        })
    }

    fn found(&self) -> bool {
        self.observation["element"].is_object()
    }

    fn finish(self, swipes: u8, reason: &str, error: Option<anyhow::Error>) -> Reply {
        let mut result = json!({
            "found": self.found(), "swipes": swipes, "reason": reason,
            "snapshot": self.snapshot, "observation": self.observation
        });
        if let Some(e) = error {
            result["observation_error"] = json!(format!("{e:#}"));
        }
        result.into()
    }
}

impl Runner {
    pub(super) fn scroll_until(&mut self, a: ScrollUntil) -> Result<Reply> {
        a.selector.validate()?;
        let gesture = a.gesture;
        let duration = gesture.duration_ms.unwrap_or(300);
        let limit = a.max_swipes.unwrap_or(5);
        let timeout = a.timeout_ms.unwrap_or(10_000);
        if limit > 20 || timeout > 60_000 || !(20..=10_000).contains(&duration) {
            return Err(invalid(
                "use max_swipes 0–20, timeout_ms 0–60000 and duration_ms 20–10000",
            ));
        }
        if gesture.x == gesture.to_x && gesture.y == gesture.to_y {
            return Err(invalid(
                "scroll_until requires distinct start and end coordinates",
            ));
        }

        let deadline = Instant::now() + Duration::from_millis(timeout.into());
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let mut page = Snapshot::default();
        page.probe = Some(Probe::Scroll(a.selector));
        let mut screen = Screen::read(self, &page)?;
        let mut swipes = 0;
        loop {
            if screen.found() {
                return Ok(screen.finish(swipes, "matched", None));
            }
            if swipes == limit {
                return Ok(screen.finish(swipes, "max_swipes", None));
            }
            if remaining() < Duration::from_millis(duration.into()) {
                return Ok(screen.finish(swipes, "timeout", None));
            }
            let before = screen.observation["screen_tag"].clone();
            self.swipe(gesture).with_context(|| format!(
                "scroll gesture {} failed after {swipes} acknowledged swipes. Check the current screen before retrying",
                swipes + 1
            ))?;
            swipes += 1;

            // An animated list can initially show the old frame. Confirm a
            // stationary screen with a second read, never with another swipe.
            for sample in 0..3 {
                if sample > 0 {
                    let delay = remaining().min(Duration::from_millis(180));
                    if delay.is_zero() {
                        return Ok(screen.finish(swipes, "timeout", None));
                    }
                    thread::sleep(delay);
                }
                let next = match Screen::read(self, &page) {
                    Ok(next) => next,
                    Err(e) => return Ok(screen.finish(swipes, "observation_error", Some(e))),
                };
                let settled = sample > 0
                    && next.observation["screen_tag"] == screen.observation["screen_tag"];
                screen = next;
                if screen.found() {
                    return Ok(screen.finish(swipes, "matched", None));
                }
                if remaining().is_zero() {
                    return Ok(screen.finish(swipes, "timeout", None));
                }
                if settled {
                    break;
                }
            }
            if before == screen.observation["screen_tag"] {
                return Ok(screen.finish(swipes, "unchanged", None));
            }
        }
    }
}
