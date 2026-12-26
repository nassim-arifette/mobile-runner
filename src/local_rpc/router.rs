//! Dispatch replies by request ID. Each session has its own one-shot receiver.
use super::{diagnostic, proc};
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, Read, Write},
    sync::{mpsc, Mutex, MutexGuard},
    time::Instant,
};

pub(super) const MAX_IN_FLIGHT: usize = 64;
const MAX_LATE: usize = 256;

pub(super) struct Packet {
    pub id: u64,
    pub bytes: Vec<u8>,
    pub notification: bool,
    pub deadline: Instant,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Queued,
    Writing,
    Sent,
}

struct Call {
    reply: mpsc::SyncSender<Result<Value>>,
    stage: Stage,
    notification: bool,
}

#[derive(Default)]
struct Pending {
    calls: HashMap<u64, Call>,
    late: HashSet<u64>,
    closed: bool,
}

#[derive(Default)]
pub(super) struct Router(Mutex<Pending>);

impl Router {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn closed(&self) -> bool {
        self.lock().closed
    }

    pub fn close(&self, reason: &str) {
        let mut state = self.lock();
        state.closed = true;
        for (_, call) in state.calls.drain() {
            let _ = call.reply.try_send(Err(anyhow::anyhow!("{reason}")));
        }
    }

    pub fn register(&self, packet: &Packet) -> Result<mpsc::Receiver<Result<Value>>> {
        let mut state = self.lock();
        ensure!(!state.closed, "local simulator disconnected");
        ensure!(
            state.calls.len() < MAX_IN_FLIGHT,
            "local simulator request queue is full"
        );
        let (reply, rx) = mpsc::sync_channel(1);
        state.calls.insert(
            packet.id,
            Call {
                reply,
                stage: Stage::Queued,
                notification: packet.notification,
            },
        );
        Ok(rx)
    }

    /// False means the pipe cannot be trusted. A write in progress may be
    /// stuck, and we must never let a queued gesture run after its deadline.
    pub fn abandon(&self, id: u64) -> bool {
        let mut state = self.lock();
        match state.calls.remove(&id).map(|call| call.stage) {
            Some(Stage::Writing) => false,
            Some(Stage::Sent) => state.late.len() < MAX_LATE && state.late.insert(id),
            Some(Stage::Queued) | None => true,
        }
    }

    pub fn write(&self, input: &mut impl Write, packet: Packet) -> Result<()> {
        {
            let mut state = self.lock();
            let Some(call) = state.calls.get_mut(&packet.id) else {
                return Ok(());
            };
            if Instant::now() >= packet.deadline {
                state.calls.remove(&packet.id);
                return Ok(());
            }
            call.stage = Stage::Writing;
        }
        input.write_all(&packet.bytes)?;
        input.flush()?;
        // A fast reply can arrive before flush returns. Do not register it twice.
        let mut state = self.lock();
        if packet.notification {
            if let Some(call) = state.calls.remove(&packet.id) {
                let _ = call.reply.try_send(Ok(Value::Null));
            }
        } else if let Some(call) = state.calls.get_mut(&packet.id) {
            call.stage = Stage::Sent;
        }
        Ok(())
    }

    fn dispatch(&self, mut frame: Value) -> Result<()> {
        let id = frame["id"]
            .as_u64()
            .context("unexpected local simulator response id")?;
        ensure!(
            frame.get("error").is_some() != frame.get("result").is_some()
                && (frame["result"].is_object() || frame["error"].is_object()),
            "invalid local simulator response"
        );
        let call = {
            let mut state = self.lock();
            if state.late.remove(&id) {
                return Ok(());
            }
            let call = state
                .calls
                .remove(&id)
                .context("unexpected local simulator response id")?;
            ensure!(
                !call.notification && call.stage != Stage::Queued,
                "unexpected local simulator response id"
            );
            call
        };
        let result = if let Some(err) = frame.get("error") {
            Err(anyhow::anyhow!(
                "local simulator RPC error: {}",
                diagnostic(&err["message"])
            ))
        } else {
            Ok(frame["result"].take())
        };
        let _ = call.reply.try_send(result);
        Ok(())
    }

    pub fn read(&self, output: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<()> {
        for _ in 0..64 {
            buf.clear();
            output
                .by_ref()
                .take(proc::LIMIT as u64 + 1)
                .read_until(b'\n', buf)?;
            ensure!(
                buf.len() <= proc::LIMIT,
                "local simulator response exceeds 32 MiB"
            );
            ensure!(
                buf.last() == Some(&b'\n'),
                "local simulator disconnected mid-frame"
            );
            let frame: Value = serde_json::from_slice(buf).context("invalid local RPC frame")?;
            ensure!(
                frame["jsonrpc"] == "2.0",
                "invalid local simulator JSON-RPC version"
            );
            if frame.get("id").is_none()
                && frame["method"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("notifications/"))
            {
                continue;
            }
            return self.dispatch(frame);
        }
        bail!("excessive local simulator notifications")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn packet(id: u64) -> Packet {
        Packet {
            id,
            bytes: format!("gesture {id}\n").into_bytes(),
            notification: false,
            deadline: Instant::now() + Duration::from_secs(30),
        }
    }

    fn send(router: &Router, id: u64) -> Result<mpsc::Receiver<Result<Value>>> {
        let request = packet(id);
        let rx = router.register(&request)?;
        let mut writes = Vec::new();
        router.write(&mut writes, request)?;
        assert_eq!(writes, format!("gesture {id}\n").as_bytes());
        Ok(rx)
    }

    #[test]
    fn replies_can_cross_without_crossing_device_sessions() -> Result<()> {
        let router = Router::default();
        let a = send(&router, 1)?;
        let b = send(&router, 2)?;
        let mut frames = concat!(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"phone\":\"東京\"}}\r\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"phone\":\"A\"}}\n",
        )
        .as_bytes();
        let mut buf = Vec::new();
        router.read(&mut frames, &mut buf)?;
        assert_eq!(b.try_recv()??["phone"], "東京");
        assert!(a.try_recv().is_err());
        router.read(&mut frames, &mut buf)?;
        assert_eq!(a.try_recv()??["phone"], "A");
        Ok(())
    }

    #[test]
    fn one_write_per_exchange_even_with_unrelated_or_partial_frames() -> Result<()> {
        for invalid in [
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{}}",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":null}\n",
            "{\"jsonrpc\":\"1.0\",\"id\":3,\"result\":{}}\n",
            "",
        ] {
            let router = Router::default();
            let reply = send(&router, 3)?;
            assert!(router
                .read(&mut invalid.as_bytes(), &mut Vec::new())
                .is_err());
            router.close("bad frame");
            assert!(reply.try_recv()?.is_err());
        }
        Ok(())
    }

    #[test]
    fn one_late_reply_is_ignored_and_a_duplicate_is_rejected() -> Result<()> {
        let router = Router::default();
        let expired = send(&router, 1)?;
        let other = send(&router, 2)?;
        assert!(router.abandon(1));
        let late = json!({"jsonrpc":"2.0","id":1,"result":{"late":true}});
        router.dispatch(late.clone())?;
        assert!(expired.try_recv().is_err());
        assert!(other.try_recv().is_err());
        router.dispatch(json!({"jsonrpc":"2.0","id":2,"result":{"ok":true}}))?;
        assert_eq!(other.try_recv()??["ok"], true);
        assert!(router.dispatch(late).is_err());
        Ok(())
    }

    #[test]
    fn abort_drains_waiters_and_drops_unwritten_commands() -> Result<()> {
        let router = Router::default();
        let sent = send(&router, 1)?;
        let queued = router.register(&packet(2))?;
        let cancelled = router.register(&packet(3))?;
        assert!(router.abandon(3));
        let mut bytes = Vec::new();
        router.write(&mut bytes, packet(3))?;
        assert!(cancelled.try_recv().is_err());
        router.close("lost connection");
        assert!(sent.try_recv()?.is_err());
        assert!(queued.try_recv()?.is_err());
        assert!(router.register(&packet(4)).is_err());
        router.write(&mut bytes, packet(2))?;
        assert!(bytes.is_empty());
        Ok(())
    }

    #[test]
    fn an_expired_command_cannot_be_written_later() -> Result<()> {
        let router = Router::default();
        let mut request = packet(1);
        request.deadline = Instant::now();
        let reply = router.register(&request)?;
        let mut bytes = Vec::new();
        router.write(&mut bytes, request)?;
        assert!(bytes.is_empty());
        assert!(reply.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn rpc_error_is_scoped_to_its_request() -> Result<()> {
        let router = Router::default();
        let first = send(&router, 1)?;
        let second = send(&router, 2)?;
        router.dispatch(json!({"jsonrpc":"2.0","id":1,"error":{"message":"failed"}}))?;
        router.dispatch(json!({"jsonrpc":"2.0","id":2,"result":{"ok":true}}))?;
        assert!(first
            .try_recv()?
            .unwrap_err()
            .to_string()
            .contains("failed"));
        assert_eq!(second.try_recv()??["ok"], true);
        Ok(())
    }

    #[test]
    fn notifications_and_outstanding_frames_are_bounded() -> Result<()> {
        let router = Router::default();
        let mut req = packet(1);
        req.notification = true;
        let reply = router.register(&req)?;
        router.write(&mut Vec::new(), req)?;
        assert!(reply.try_recv()??.is_null());
        let frames = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n".repeat(64);
        assert!(router
            .read(&mut frames.as_bytes(), &mut Vec::new())
            .is_err());
        for id in 2..(MAX_IN_FLIGHT as u64 + 2) {
            drop(send(&router, id)?);
        }
        assert!(router.register(&packet(900)).is_err());
        Ok(())
    }

    #[test]
    fn unacknowledged_commands_have_a_finite_limit() -> Result<()> {
        let router = Router::default();
        for id in 1..=MAX_LATE as u64 {
            drop(send(&router, id)?);
            assert!(router.abandon(id));
        }
        let over = MAX_LATE as u64 + 1;
        drop(send(&router, over)?);
        assert!(!router.abandon(over));
        Ok(())
    }
}
