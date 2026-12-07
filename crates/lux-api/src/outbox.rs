//! Per-connection send queues and their scheduling (01 §10.7, §14.5).
//!
//! Every connection has one [`Outbox`], filled by the hub, by request handlers and by stream
//! producers, and drained by the connection's writer task in priority order:
//!
//! 1. **responses** to this client's requests (never dropped; bounded by the in-flight limit);
//! 2. **reliable** notifications (`doc.patch`, `doc.reset`, `history.changed`, `diag`, …),
//!    bounded by bytes and count. Overflowing marks the client *lagging*: the queue is cleared
//!    and replaced by one `doc.reset {reason: "lag"}`; patches are not queued again until the
//!    client re-snapshots ([`Outbox::clear_lagging`]);
//! 3. **latest-wins** notifications: one pending message per topic, a newer one replaces it;
//! 4. **lossy** notifications (`log`): a small ring, oldest dropped;
//! 5. **binary stream frames**: at most [`STREAM_FRAMES`] complete frames per stream, the
//!    oldest unsent frame is dropped; streams are served round-robin.
//!
//! The scheme keeps a slow client from ever blocking the hub or other clients: every push is
//! O(1) amortised under a short uncontended mutex and never waits.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

use crate::proto::Topic;
use crate::stream::{FrameFlags, HEADER_LEN};

/// Complete frames kept per stream before the oldest is dropped.
pub const STREAM_FRAMES: usize = 2;
/// Lossy ring size.
pub const LOSSY_CAPACITY: usize = 256;

/// Reliable-queue bounds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OutboxLimits {
    /// Max queued reliable bytes (default 8 MiB).
    pub reliable_bytes: usize,
    /// Max queued reliable messages (default 10 000).
    pub reliable_count: usize,
}

impl Default for OutboxLimits {
    fn default() -> Self {
        Self {
            reliable_bytes: 8 << 20,
            reliable_count: 10_000,
        }
    }
}

/// One message for the socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutMsg {
    /// A text frame.
    Text(String),
    /// A binary frame.
    Binary(Arc<[u8]>),
    /// Close the connection with this code and reason (always the last message).
    Close(u16, String),
}

/// Result of a reliable push.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pushed {
    /// Queued.
    Queued,
    /// The client is lagging (or just became so); the message was dropped.
    Lagging,
    /// The outbox is closed.
    Closed,
}

#[derive(Debug, Default)]
struct StreamQueue {
    msgs: VecDeque<Arc<[u8]>>,
    /// Complete frames queued (count of `LAST_CHUNK` messages).
    frames: usize,
    /// The writer has sent part of the frame at the front.
    mid_frame: bool,
}

#[derive(Debug, Default)]
struct State {
    responses: VecDeque<String>,
    reliable: VecDeque<String>,
    reliable_bytes: usize,
    latest: BTreeMap<u32, String>,
    lossy: VecDeque<String>,
    streams: BTreeMap<u16, StreamQueue>,
    next_stream: u16,
    lagging: bool,
    close: Option<(u16, String)>,
    closed: bool,
    dropped_frames: u64,
}

/// Counters for metrics and tests.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OutboxStats {
    /// Queued reliable bytes.
    pub reliable_bytes: usize,
    /// Queued reliable messages.
    pub reliable_len: usize,
    /// Stream frames dropped because the client was slow.
    pub dropped_frames: u64,
    /// Lagging flag.
    pub lagging: bool,
}

/// A connection's prioritized send queues.
#[derive(Debug)]
pub struct Outbox {
    state: Mutex<State>,
    notify: Notify,
    limits: OutboxLimits,
}

fn is_last_chunk(msg: &[u8]) -> bool {
    msg.get(5)
        .is_some_and(|f| FrameFlags(*f).has(FrameFlags::LAST_CHUNK))
        && msg.len() >= HEADER_LEN
}

impl Outbox {
    /// A new, empty outbox.
    #[must_use]
    pub fn new(limits: OutboxLimits) -> Self {
        Self {
            state: Mutex::new(State::default()),
            notify: Notify::new(),
            limits,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding this lock cannot leave the queues inconsistent (every
        // mutation is a single push/pop), so a poisoned lock is still usable.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queue a response (never dropped).
    pub fn push_response(&self, text: String) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        s.responses.push_back(text);
        drop(s);
        self.notify.notify_one();
    }

    /// Queue a reliable notification. On overflow the queue is replaced by `reset` (the
    /// `doc.reset {reason: "lag"}` text) and the client is marked lagging.
    pub fn push_reliable(&self, text: String, reset: impl FnOnce() -> String) -> Pushed {
        let mut s = self.lock();
        if s.closed {
            return Pushed::Closed;
        }
        if s.lagging {
            return Pushed::Lagging;
        }
        if s.reliable_bytes + text.len() > self.limits.reliable_bytes
            || s.reliable.len() + 1 > self.limits.reliable_count
        {
            s.reliable.clear();
            s.latest.clear();
            let r = reset();
            s.reliable_bytes = r.len();
            s.reliable.push_back(r);
            s.lagging = true;
            drop(s);
            self.notify.notify_one();
            return Pushed::Lagging;
        }
        s.reliable_bytes += text.len();
        s.reliable.push_back(text);
        drop(s);
        self.notify.notify_one();
        Pushed::Queued
    }

    /// Queue a notification that must not be dropped even while lagging (`doc.reset`,
    /// `client.error`, `gesture.preempted`): counts against nothing.
    pub fn push_control(&self, text: String) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        s.reliable_bytes += text.len();
        s.reliable.push_back(text);
        drop(s);
        self.notify.notify_one();
    }

    /// `true` while the client must resync.
    #[must_use]
    pub fn is_lagging(&self) -> bool {
        self.lock().lagging
    }

    /// The client re-snapshotted: deliver patches again.
    pub fn clear_lagging(&self) {
        self.lock().lagging = false;
    }

    /// Queue a latest-wins notification (replaces a pending one of the same topic).
    pub fn push_latest(&self, topic: Topic, text: String) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        s.latest.insert(topic.bit(), text);
        drop(s);
        self.notify.notify_one();
    }

    /// Queue a lossy notification.
    pub fn push_lossy(&self, text: String) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        if s.lossy.len() >= LOSSY_CAPACITY {
            s.lossy.pop_front();
        }
        s.lossy.push_back(text);
        drop(s);
        self.notify.notify_one();
    }

    /// Queue one binary stream message (a frame or one chunk of it). Keeps at most
    /// [`STREAM_FRAMES`] complete frames per stream, dropping the oldest frame not yet
    /// started.
    pub fn push_frame(&self, stream_id: u16, msg: Arc<[u8]>) {
        let mut s = self.lock();
        if s.closed {
            return;
        }
        let last = is_last_chunk(&msg);
        let q = s.streams.entry(stream_id).or_default();
        q.msgs.push_back(msg);
        if last {
            q.frames += 1;
        }
        let mut dropped = 0;
        while q.frames > STREAM_FRAMES {
            // Find the first frame not yet started and remove it.
            let mut start = 0;
            if q.mid_frame {
                // Skip the frame in progress.
                while let Some(m) = q.msgs.get(start) {
                    start += 1;
                    if is_last_chunk(m) {
                        break;
                    }
                }
            }
            let mut end = start;
            while let Some(m) = q.msgs.get(end) {
                end += 1;
                if is_last_chunk(m) {
                    break;
                }
            }
            if end == start {
                break;
            }
            q.msgs.drain(start..end);
            q.frames -= 1;
            dropped += 1;
        }
        s.dropped_frames += dropped;
        drop(s);
        self.notify.notify_one();
    }

    /// Forget a closed stream's queued frames.
    pub fn drop_stream(&self, stream_id: u16) {
        self.lock().streams.remove(&stream_id);
    }

    /// Close: everything already queued at a higher priority than streams is still sent,
    /// then a close frame.
    pub fn close(&self, code: u16, reason: impl Into<String>) {
        let mut s = self.lock();
        if s.close.is_none() {
            s.close = Some((code, reason.into()));
        }
        drop(s);
        self.notify.notify_one();
    }

    /// `true` once closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        let s = self.lock();
        s.closed || s.close.is_some()
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> OutboxStats {
        let s = self.lock();
        OutboxStats {
            reliable_bytes: s.reliable_bytes,
            reliable_len: s.reliable.len(),
            dropped_frames: s.dropped_frames,
            lagging: s.lagging,
        }
    }

    /// Pop the next message in priority order, if any.
    #[must_use]
    pub fn try_next(&self) -> Option<OutMsg> {
        let mut s = self.lock();
        if s.closed {
            return None;
        }
        if let Some(t) = s.responses.pop_front() {
            return Some(OutMsg::Text(t));
        }
        if let Some(t) = s.reliable.pop_front() {
            s.reliable_bytes = s.reliable_bytes.saturating_sub(t.len());
            return Some(OutMsg::Text(t));
        }
        if let Some((_, t)) = s.latest.pop_first() {
            return Some(OutMsg::Text(t));
        }
        if let Some(t) = s.lossy.pop_front() {
            return Some(OutMsg::Text(t));
        }
        if let Some(close) = s.close.take() {
            s.closed = true;
            s.streams.clear();
            return Some(OutMsg::Close(close.0, close.1));
        }
        // Round-robin over streams; a frame in progress is finished first.
        let ids: Vec<u16> = s.streams.keys().copied().collect();
        if ids.is_empty() {
            return None;
        }
        let in_progress = s
            .streams
            .iter()
            .find(|(_, q)| q.mid_frame)
            .map(|(id, _)| *id);
        let pick = in_progress.or_else(|| {
            let start = ids.partition_point(|id| *id < s.next_stream);
            ids[start..]
                .iter()
                .chain(&ids[..start])
                .copied()
                .find(|id| s.streams.get(id).is_some_and(|q| !q.msgs.is_empty()))
        })?;
        let q = s.streams.get_mut(&pick)?;
        let msg = q.msgs.pop_front()?;
        if is_last_chunk(&msg) {
            q.frames = q.frames.saturating_sub(1);
            q.mid_frame = false;
            s.next_stream = pick.wrapping_add(1);
        } else {
            q.mid_frame = true;
        }
        Some(OutMsg::Binary(msg))
    }

    /// Wait for the next message. Returns `None` after the close frame was handed out.
    pub async fn next(&self) -> Option<OutMsg> {
        loop {
            let notified = self.notify.notified();
            if let Some(m) = self.try_next() {
                return Some(m);
            }
            if self.lock().closed {
                return None;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::stream::{Lxb1Header, StreamKind};

    fn frame(stream_id: u16, seq: u32, last: bool) -> Arc<[u8]> {
        let flags = if last { FrameFlags::LAST_CHUNK } else { 0 };
        Lxb1Header {
            kind: StreamKind::Pixels,
            flags: FrameFlags(flags),
            stream_id,
            seq,
            epoch_lo: 0,
            frame_time_ns: 0,
            payload_len: 0,
            chunk_index: 0,
            chunk_count: 1,
        }
        .encode()
        .to_vec()
        .into()
    }

    fn seq_of(m: &OutMsg) -> u32 {
        let OutMsg::Binary(b) = m else { panic!() };
        Lxb1Header::decode(b).unwrap().seq
    }

    #[test]
    fn priority_order() {
        let o = Outbox::new(OutboxLimits::default());
        o.push_frame(1, frame(1, 0, true));
        o.push_lossy("log".into());
        o.push_latest(Topic::EngineStatus, "s1".into());
        o.push_latest(Topic::EngineStatus, "s2".into());
        o.push_reliable("patch".into(), String::new);
        o.push_response("resp".into());
        let got: Vec<OutMsg> = std::iter::from_fn(|| o.try_next()).collect();
        assert_eq!(got[0], OutMsg::Text("resp".into()));
        assert_eq!(got[1], OutMsg::Text("patch".into()));
        assert_eq!(got[2], OutMsg::Text("s2".into()));
        assert_eq!(got[3], OutMsg::Text("log".into()));
        assert!(matches!(got[4], OutMsg::Binary(_)));
        assert_eq!(got.len(), 5);
    }

    #[test]
    fn reliable_overflow_marks_lagging() {
        let o = Outbox::new(OutboxLimits {
            reliable_bytes: 100,
            reliable_count: 3,
        });
        for _ in 0..3 {
            assert_eq!(
                o.push_reliable("p".into(), || "reset".into()),
                Pushed::Queued
            );
        }
        assert_eq!(
            o.push_reliable("p".into(), || "reset".into()),
            Pushed::Lagging
        );
        assert!(o.is_lagging());
        assert_eq!(
            o.push_reliable("p".into(), || "reset".into()),
            Pushed::Lagging
        );
        assert_eq!(o.try_next(), Some(OutMsg::Text("reset".into())));
        assert_eq!(o.try_next(), None);
        o.clear_lagging();
        assert_eq!(o.push_reliable("p".into(), String::new), Pushed::Queued);
    }

    #[test]
    fn streams_keep_two_frames_drop_oldest() {
        let o = Outbox::new(OutboxLimits::default());
        for seq in 0..5 {
            o.push_frame(7, frame(7, seq, true));
        }
        assert_eq!(o.stats().dropped_frames, 3);
        assert_eq!(seq_of(&o.try_next().unwrap()), 3);
        assert_eq!(seq_of(&o.try_next().unwrap()), 4);
        assert_eq!(o.try_next(), None);
    }

    #[test]
    fn chunked_frame_in_progress_is_not_torn() {
        let o = Outbox::new(OutboxLimits::default());
        o.push_frame(1, frame(1, 0, false));
        o.push_frame(1, frame(1, 0, true));
        assert_eq!(seq_of(&o.try_next().unwrap()), 0); // first chunk of frame 0 sent
        for seq in 1..4 {
            o.push_frame(1, frame(1, seq, true));
        }
        // Frame 0's tail is still delivered (it counts as one of the two queued frames);
        // frames 1 and 2 were dropped as the oldest unstarted frames; 3 is kept.
        let rest: Vec<u32> = std::iter::from_fn(|| o.try_next())
            .map(|m| seq_of(&m))
            .collect();
        assert_eq!(rest, [0, 3]);
    }

    #[test]
    fn streams_round_robin_and_close_last() {
        let o = Outbox::new(OutboxLimits::default());
        o.push_frame(1, frame(1, 10, true));
        o.push_frame(1, frame(1, 11, true));
        o.push_frame(2, frame(2, 20, true));
        let order: Vec<u32> = (0..3).map(|_| seq_of(&o.try_next().unwrap())).collect();
        assert_eq!(order, [10, 20, 11]);
        o.push_frame(1, frame(1, 12, true));
        o.push_response("r".into());
        o.close(1001, "bye");
        assert_eq!(o.try_next(), Some(OutMsg::Text("r".into())));
        assert_eq!(o.try_next(), Some(OutMsg::Close(1001, "bye".into())));
        assert_eq!(o.try_next(), None);
        assert!(o.is_closed());
    }
}
