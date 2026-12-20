//! App installation, launch and bounded enumeration across daemon versions.

use super::{Client, GUEST_UI_TIMEOUT};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const APPS_PAGE_SIZE: usize = 1000;
const MAX_APP_PAGES: usize = 10;
const MAX_APP_BYTES: usize = 16 * 1024 * 1024;

fn launch_timeout(value: Option<&str>) -> Result<Duration> {
    let Some(value) = value else {
        return Ok(GUEST_UI_TIMEOUT);
    };
    match value.parse::<u64>() {
        Ok(seconds @ 1..=300) => Ok(Duration::from_secs(seconds)),
        _ => bail!("MOBILE_VPHONE_LAUNCH_TIMEOUT_SECS must be between 1 and 300"),
    }
}

impl Client {
    pub fn install_ipa(&self, local: &Path) -> Result<Value> {
        let path = local.canonicalize().context("IPA path")?;
        ensure!(
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("ipa")),
            "expected a local .ipa file"
        );
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("invalid IPA filename")?;
        let guest = format!("/var/root/Library/Caches/{name}");
        self.upload(&path, &guest, Duration::from_secs(300))?;
        self.rpc(
            "apps.install",
            json!({"path": guest}),
            Duration::from_secs(600),
        )
    }

    pub fn launch(&self, bundle_id: &str, prepare_screen: bool) -> Result<Value> {
        ensure!(
            !bundle_id.is_empty()
                && bundle_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')),
            "invalid iOS bundle identifier"
        );
        // Validate before touching the display. Memory pressure on a paired
        // host can delay the guest reply after the system accepted the launch.
        let timeout = launch_timeout(
            std::env::var("MOBILE_VPHONE_LAUNCH_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )?;
        if prepare_screen && !self.session.unlocked.load(Ordering::Acquire) {
            // A working apps.list can precede a usable display. The official
            // screen.unlock checks the current state and never gets a passcode.
            let screen = self.unlock().context(
                "launch requires a running vphoned with screen.unlock and a passcode-free test VM",
            )?;
            ensure!(screen["locked"] != true, "vphone screen is still locked");
            ensure!(screen["screen_off"] != true, "vphone display is still off");
            ensure!(
                screen["locked"] == false && screen["screen_off"] == false,
                "vphoned screen.unlock did not confirm an unlocked, active display"
            );
            self.session.unlocked.store(true, Ordering::Release);
        }
        let result = self
            .rpc("apps.launch", json!({"bundle_id": bundle_id}), timeout)
            .and_then(|reply| {
                ensure!(
                    reply["frontmost_verified"] != false,
                    "vphoned could not confirm that {bundle_id} reached the foreground"
                );
                Ok(reply)
            });
        if result.is_err() {
            self.session.unlocked.store(false, Ordering::Release);
        }
        result
    }

    pub fn list_apps(&self) -> Result<Value> {
        self.list_apps_bounded(MAX_APP_BYTES)
    }

    pub(super) fn list_apps_bounded(&self, mut budget: usize) -> Result<Value> {
        let deadline = Instant::now() + GUEST_UI_TIMEOUT;
        collect_pages(|cursor| {
            let timeout = deadline.saturating_duration_since(Instant::now());
            ensure!(!timeout.is_zero(), "apps.list pagination timed out");
            ensure!(budget > 0, "apps.list response byte budget exhausted");
            let mut params = json!({"limit": APPS_PAGE_SIZE});
            if let Some(cursor) = cursor {
                params["cursor"] = json!(cursor);
            }
            self.rpc_bounded("apps.list", params, timeout, &mut budget)
        })
    }
}

/// Keep pagination checks separate from the byte and time budgets of the transport.
fn collect_pages(mut fetch: impl FnMut(Option<&str>) -> Result<Value>) -> Result<Value> {
    let mut page = fetch(None)?;
    // Older daemons returned an unpaged result. Leave its shape intact.
    if page["next_cursor"].is_null()
        && (page.get("truncated").is_none()
            || (page["truncated"] == false && page.get("total").is_none()))
    {
        return Ok(page);
    }
    let key = ["apps", "applications", "items"]
        .into_iter()
        .find(|key| page[*key].is_array())
        .context("apps.list missing app array")?;
    let total = page["total"].as_u64().context("apps.list invalid total")?;
    ensure!(
        total <= (APPS_PAGE_SIZE * MAX_APP_PAGES) as u64,
        "apps.list exceeds the {MAX_APP_PAGES}-page budget"
    );
    let mut cursors = HashSet::new();
    let mut apps = Vec::new();
    loop {
        let (count, truncated) = append_page(&mut apps, &mut page, key, total)?;
        let received = apps.len() as u64;
        if !truncated {
            ensure!(
                page["next_cursor"].is_null(),
                "apps.list unexpected final next_cursor"
            );
            ensure!(
                received == total,
                "apps.list changed during pagination: received {received} of {total} apps"
            );
            break;
        }
        let cursor = page
            .get("next_cursor")
            .context("apps.list missing next_cursor")?
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
            .context("apps.list invalid next_cursor")?;
        ensure!(
            cursors.insert(cursor.to_owned()),
            "apps.list repeated next_cursor"
        );
        ensure!(
            cursors.len() < MAX_APP_PAGES,
            "apps.list exceeds the {MAX_APP_PAGES}-page budget"
        );
        ensure!(
            count > 0 && received < total,
            "apps.list changed during pagination: inconsistent partial page"
        );
        page = fetch(Some(cursor))?;
    }
    if !cursors.is_empty() {
        ensure_distinct_apps(&apps)?;
        page["count"] = json!(total);
    }
    page[key] = Value::Array(apps);
    Ok(page)
}

fn append_page(
    apps: &mut Vec<Value>,
    page: &mut Value,
    key: &str,
    total: u64,
) -> Result<(usize, bool)> {
    ensure!(
        page["total"].as_u64() == Some(total),
        "apps.list changed during pagination: inconsistent total"
    );
    let truncated = page["truncated"]
        .as_bool()
        .context("apps.list invalid truncated flag")?;
    let batch = page
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .context("apps.list missing app array")?;
    let count = batch.len();
    ensure!(
        count <= APPS_PAGE_SIZE,
        "apps.list page exceeds {APPS_PAGE_SIZE} apps"
    );
    if apps.is_empty() {
        *apps = std::mem::take(batch);
    } else {
        apps.append(batch);
    }
    if let Some(value) = page.get("count") {
        ensure!(
            value.as_u64() == Some(count as u64),
            "apps.list inconsistent page count"
        );
    }
    Ok((count, truncated))
}

fn ensure_distinct_apps(apps: &[Value]) -> Result<()> {
    // A cursor points into a fresh listing. A shift can repeat an
    // entry even when total stayed constant. Keep distinct paths.
    let mut seen = HashSet::new();
    for app in apps {
        let id = app["bundle_id"]
            .as_str()
            .context("apps.list missing bundle_id")?;
        let path = app["path"].as_str().or_else(|| app["bundle_path"].as_str());
        ensure!(
            seen.insert((id, path)),
            "apps.list changed during pagination: repeated app"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_wait_is_opt_in_and_bounded() -> Result<()> {
        assert_eq!(launch_timeout(None)?, Duration::from_secs(90));
        for seconds in [1, 210, 300] {
            assert_eq!(
                launch_timeout(Some(&seconds.to_string()))?,
                Duration::from_secs(seconds)
            );
        }
        for invalid in ["", "0", "301", "-1", "2s", "1.5"] {
            assert!(launch_timeout(Some(invalid)).is_err());
        }
        Ok(())
    }
}
