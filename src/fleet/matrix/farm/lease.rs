//! Reserve every job name atomically, before the first boot. Each job owns
//! a fresh slot until cleanup. Competing callers cannot adopt these devices.
use crate::fleet::{Fleet, Slot, SlotMap, MAX_TARGETS};
use anyhow::{ensure, Result};
use std::sync::Arc;

pub(super) struct Lease<'a> {
    fleet: &'a Fleet,
    pub(super) slots: SlotMap,
}

impl<'a> Lease<'a> {
    pub(super) fn acquire(fleet: &'a Fleet, names: &[String], plan: bool) -> Result<Option<Self>> {
        let mut slots = fleet.slots.lock().unwrap();
        fleet.check_running()?;
        fleet.prune_empty_slots(&mut slots);
        let mut watch = fleet.watch();
        ensure!(
            watch.farm.is_empty(),
            "a device group is already running on this server"
        );
        for name in names {
            ensure!(
                !slots.contains_key(name),
                "group target {name:?} is already in use"
            );
        }
        ensure!(
            slots.len() + names.len() <= MAX_TARGETS,
            "too many live sessions and group targets"
        );
        if plan {
            return Ok(None);
        }
        let owned = names
            .iter()
            .map(|name| {
                let slot = Slot::default();
                slots.insert(name.clone(), slot.clone());
                watch.farm.insert(name.clone());
                (name.clone(), slot)
            })
            .collect();
        Ok(Some(Self {
            fleet,
            slots: owned,
        }))
    }

    /// Transfer only fully booted guests. The final drop opens all successful
    /// targets to normal calls at once, after all failed jobs have shut down.
    pub(super) fn publish(&mut self, name: &str, keep_awake: bool) {
        if self.slots.remove(name).is_some() && keep_awake {
            self.fleet.watch().awake.insert(name.to_owned());
        }
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut slots = self.fleet.slots.lock().unwrap();
        let mut watch = self.fleet.watch();
        for (name, owned) in &self.slots {
            if slots.get(name).is_some_and(|s| Arc::ptr_eq(s, owned)) {
                slots.remove(name);
                watch.end_session(name);
            }
        }
        // Only one lease can exist for the fleet at a time.
        watch.farm.clear();
    }
}
