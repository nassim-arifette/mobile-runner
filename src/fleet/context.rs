//! Call-local access gates and boot-time reservations. A dispatch passes its
//! gate to worker threads explicitly. A boot installs its own reservation.

use super::Fleet;
use anyhow::Result;
use std::{cell::RefCell, sync::Arc};

/// How a call that passed its gate may use the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// As usual: a paused device is resumed, and the call counts as activity.
    Act,
    /// Read only, for an observer. The device must be running. The call does
    /// not count as activity, so the idle monitor pauses the device on time.
    Watch,
}

/// Decides whether a call may go on once it holds a target's runner, before
/// it touches the device. Takes the target and whether its device is paused.
/// Studio applies manual control here to calls that waited for the device.
pub type Gate = dyn Fn(&str, bool) -> Result<Access> + Send + Sync;

thread_local! {
    static GATE: RefCell<Option<Arc<Gate>>> = const { RefCell::new(None) };
}

/// Runs `f` with `gate` applied to every target that `Fleet::call` acts on
/// from this thread, each target of a matrix or pair included. `None` runs
/// ungated.
pub fn gated<R>(gate: Option<Arc<Gate>>, f: impl FnOnce() -> R) -> R {
    GATE.with(|cell| scoped(cell, gate, f))
}

pub(super) fn current_gate() -> Option<Arc<Gate>> {
    GATE.with(|cell| cell.borrow().clone())
}

thread_local! {
    /// The fleet and target of the start running on this thread, if any.
    static RESERVE: RefCell<Option<(Fleet, String)>> = const { RefCell::new(None) };
}

/// Reserves `device` (a key as `requested_devices` writes it) for the target
/// whose start runs on this thread, as soon as the start knows it and before
/// the device is ready. Another target can then not attach it during the
/// boot. Fails when another target already drives it. Outside a start, as
/// for the CLI, it does nothing.
pub fn reserve(device: &str) -> Result<()> {
    let context = RESERVE.with(|r| r.borrow().clone());
    match context {
        Some((fleet, target)) => fleet.claim(&target, &[device.to_owned()]),
        None => Ok(()),
    }
}

/// Fails once the runner shuts down. A start that can wait for minutes asks
/// between two looks at its device, so that Ctrl-C does not wait as long.
pub fn check_start() -> Result<()> {
    RESERVE.with(|r| match &*r.borrow() {
        Some((fleet, _)) => fleet.check_running(),
        None => Ok(()),
    })
}

/// Runs `f` with `reserve` claiming devices for `target` of `fleet`.
pub(super) fn reserving<R>(fleet: &Fleet, target: &str, f: impl FnOnce() -> R) -> R {
    let context = Some((fleet.clone(), target.to_owned()));
    RESERVE.with(|cell| scoped(cell, context, f))
}

// Release the borrow before the call. Nested dispatches may set the same
// thread-local again, and unwinding must restore the enclosing context.
fn scoped<T, R>(cell: &RefCell<Option<T>>, value: Option<T>, f: impl FnOnce() -> R) -> R {
    struct Restore<'a, T> {
        cell: &'a RefCell<Option<T>>,
        previous: Option<T>,
    }

    impl<T> Drop for Restore<'_, T> {
        fn drop(&mut self) {
            *self.cell.borrow_mut() = self.previous.take();
        }
    }

    let _restore = Restore {
        cell,
        previous: cell.replace(value),
    };
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::catch_unwind;

    #[test]
    fn nested_and_panicking_calls_restore_the_outer_gate() {
        let outer: Arc<Gate> = Arc::new(|_, _| Ok(Access::Watch));
        gated(Some(outer.clone()), || {
            gated(None, || assert!(current_gate().is_none()));
            assert!(Arc::ptr_eq(&outer, &current_gate().unwrap()));
            let result = catch_unwind(|| gated(None, || panic!("interrupted call")));
            assert!(result.is_err());
            assert!(Arc::ptr_eq(&outer, &current_gate().unwrap()));
        });
        assert!(current_gate().is_none());
    }

    #[test]
    fn a_start_learns_that_the_runner_shuts_down() {
        let fleet = Fleet::default();
        let ask = || reserving(&fleet, "phone λ", check_start);
        assert!(ask().is_ok());
        fleet.close_all();
        assert!(ask().is_err());
        assert!(check_start().is_ok(), "outside a start");
    }
}
