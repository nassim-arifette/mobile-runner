//! Retain the SDK's default assignment for ordinary launches. Emulator
//! 37.3.10 stops looking after 16 pairs, even when an explicit port works.

use anyhow::{ensure, Context, Result};
use std::{collections::BTreeMap, net::TcpListener, process::Command, sync::Mutex};

type Ports = Mutex<BTreeMap<u16, usize>>;
static OWNED: Ports = Mutex::new(BTreeMap::new());

// A lease lives from launch through child shutdown. An attached emulator
// never holds one. Count duplicate reports until the fleet retires a stale
// owner or rejects the new child under its existing serial check.
pub(crate) struct PortLease<'a> {
    pool: &'a Ports,
    port: Option<u16>,
}

impl PortLease<'static> {
    pub(super) fn configure(cmd: &mut Command, read_only: bool) -> Result<Self> {
        let local = std::env::var_os("ADB_SERVER_SOCKET").is_none()
            && std::env::var_os("ANDROID_ADB_SERVER_ADDRESS").is_none();
        let lease = Self::request(&OWNED, read_only && local, pair_available)?;
        if let Some(port) = lease.port {
            cmd.arg("-port").arg(port.to_string());
        }
        Ok(lease)
    }
}

impl<'a> PortLease<'a> {
    fn request(pool: &'a Ports, extend: bool, available: impl Fn(u16) -> bool) -> Result<Self> {
        let mut active = pool.lock().unwrap();
        let mut slot = Self { pool, port: None };
        if extend && (5554..=5584).step_by(2).all(|p| active.contains_key(&p)) {
            // Reserve both adjacent ports logically before spawning. Only the
            // child can bind the pair for its lifetime and confirm the choice.
            let port = (5586..=5680)
                .step_by(2)
                .find(|p| !active.contains_key(p) && available(*p))
                .context("No free Android emulator port pair. Stop a device and try again.")?;
            active.insert(port, 1);
            slot.port = Some(port);
        }
        Ok(slot)
    }

    pub(super) fn reported(&mut self, port: u16) -> Result<()> {
        if let Some(expected) = self.port {
            ensure!(
                port == expected,
                "Android emulator reported an unexpected console port"
            );
        } else {
            *self.pool.lock().unwrap().entry(port).or_default() += 1;
            self.port = Some(port);
        }
        Ok(())
    }
}

impl Drop for PortLease<'_> {
    fn drop(&mut self) {
        if let Some(port) = self.port {
            let mut active = self.pool.lock().unwrap();
            if let Some(n) = active.get_mut(&port) {
                *n -= 1;
                if *n == 0 {
                    active.remove(&port);
                }
            }
        }
    }
}

fn pair_available(port: u16) -> bool {
    let bind = |p| TcpListener::bind(("127.0.0.1", p));
    let Ok(_console) = bind(port) else {
        return false;
    };
    port.checked_add(1).is_some_and(|adb| bind(adb).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_sdk_assignment_until_all_sixteen_ports_are_owned() -> Result<()> {
        let pool = Mutex::default();
        let mut running = Vec::new();
        for port in (5554..=5584).step_by(2) {
            let mut slot = PortLease::request(&pool, true, |_| panic!("unexpected local bind"))?;
            assert_eq!(slot.port, None);
            slot.reported(port)?;
            running.push(slot);
        }
        let writable = PortLease::request(&pool, false, |_| panic!("writable template"))?;
        assert_eq!(writable.port, None);
        let mut next = PortLease::request(&pool, true, |port| port != 5586)?;
        assert_eq!(next.port, Some(5588));
        assert!(next.reported(5590).is_err());
        let mut other = PortLease::request(&pool, true, |port| port != 5586)?;
        assert_eq!(other.port, Some(5590));
        other.reported(5590)?;
        drop(next);
        assert_eq!(
            PortLease::request(&pool, true, |p| p != 5586)?.port,
            Some(5588)
        );
        running.pop();
        assert_eq!(PortLease::request(&pool, true, |_| true)?.port, None);
        Ok(())
    }

    #[test]
    fn either_busy_socket_rules_out_a_pair() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        assert!(!pair_available(port - 1));
        assert!(!pair_available(port));
        Ok(())
    }

    #[test]
    fn dropping_a_stale_child_keeps_its_replacement_reserved() -> Result<()> {
        let pool = Mutex::default();
        let mut old = PortLease::request(&pool, true, |_| false)?;
        old.reported(5554)?;
        let mut new = PortLease::request(&pool, true, |_| false)?;
        new.reported(5554)?;
        drop(old);
        assert!(pool.lock().unwrap().contains_key(&5554));
        drop(new);
        assert!(pool.lock().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn refuse_exhaustion_and_release_every_lease_on_drop() -> Result<()> {
        let pool = Mutex::default();
        let mut running = Vec::new();
        for port in (5554..=5680).step_by(2) {
            let mut slot = PortLease::request(&pool, true, |_| true)?;
            assert_eq!(slot.port, (port >= 5586).then_some(port));
            slot.reported(port)?;
            running.push(slot);
        }
        assert!(PortLease::request(&pool, true, |_| true).is_err());
        running.pop();
        assert!(PortLease::request(&pool, true, |_| false).is_err());
        drop(running);
        assert!(pool.lock().unwrap().is_empty());
        Ok(())
    }
}
