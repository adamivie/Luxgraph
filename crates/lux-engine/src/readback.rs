//! Readback snapshot (01 §5.6, channel C8), M1a owner key **compiler** (buffers are sized by
//! the Compiler per epoch and handed over with the swap; Render writes them in place every
//! `readback_every` ticks into a triple buffer; Control reads the latest and republishes an
//! immutable [`lux_api::ReadbackSnapshot`] for the API at ≤ 30 Hz).

use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use lux_api::ReadbackSnapshot;
use lux_api::control::TransportView;
use lux_api::proto::{MeterLevels, MetersMsg, PsuMeterMsg, StripMeterMsg, TrackSessionMsg};
use lux_color::LimiterState;
use lux_color::power::{MAX_PSUS, PowerPlan};
use lux_core::rt::SlotState;
use lux_core::{Epoch, FrameIndex, MonoNs};
use lux_mixer::program::{MixerProgram, StripKind};
use lux_mixer::{MeterBlock, MixerRt, PlayState, StripMeter};
use lux_show::transport::{PlayStateTag, TransportSnapshot};

/// Maximum republish rate of the API view (01 §5.6: ≤ 30 Hz).
pub const READBACK_PUBLISH_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// One readback, preallocated (Render never allocates to fill it).
#[derive(Clone, Debug)]
pub struct Readback {
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
    /// Resolved value per slot (len = slots in epoch; capacity = max slots).
    pub resolved: Box<[[f32; 4]]>,
    /// `live_active` bitset per slot.
    pub live_mask: Box<[u64]>,
    /// `arr_overridden` bitset per slot (06 SC-06-2).
    pub arr_mask: Box<[u64]>,
    /// Back-to-arrangement lit.
    pub bta_needed: bool,
    /// Transport.
    pub transport: Option<TransportSnapshot>,
    /// Strip and master meters of the frame (05-11; preallocated per strip).
    pub meters: MeterBlock,
    /// `meters` holds this frame's values (false: the backend had none yet).
    pub have_meters: bool,
    /// Document path of each meter strip (`/tracks/{id}`, `/buses/{id}`, `/master`), set by
    /// Control when it sizes the buffer; Render never touches it.
    pub strip_paths: Arc<[String]>,
    /// Clip launch state per strip (preallocated, one per strip of `strip_paths`).
    pub play: Box<[PlayState]>,
    /// `play` holds this frame's values.
    pub have_play: bool,
    /// The launchable (content) strips reported in the session grid, set by Control.
    pub session: Arc<[SessionStrip]>,
}

/// One launchable strip of the session grid (01 §10.6): its strip index and track id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStrip {
    /// Strip index in the mixer program.
    pub strip: u16,
    /// Track id (canonical text).
    pub track: String,
}

/// What a readback buffer is sized and named for: meter strip paths and session strips.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StripLayout {
    /// Document path per strip (see [`strip_paths`]).
    pub paths: Arc<[String]>,
    /// Launchable strips (see [`session_strips`]).
    pub session: Arc<[SessionStrip]>,
}

impl StripLayout {
    /// The layout of `program`.
    #[must_use]
    pub fn of(program: &MixerProgram) -> Self {
        Self {
            paths: strip_paths(program),
            session: session_strips(program),
        }
    }
}

impl Readback {
    /// Preallocate for `slots` slots.
    #[must_use]
    pub fn with_capacity(slots: usize) -> Self {
        let words = slots.div_ceil(64);
        Self {
            epoch: Epoch::default(),
            frame: FrameIndex::default(),
            frame_time: MonoNs::default(),
            resolved: vec![[0.0; 4]; slots].into_boxed_slice(),
            live_mask: vec![0; words].into_boxed_slice(),
            arr_mask: vec![0; words].into_boxed_slice(),
            bta_needed: false,
            transport: None,
            meters: MeterBlock {
                power: vec![lux_core::rt::PsuMeter::default(); MAX_PSUS].into_boxed_slice(),
                ..MeterBlock::default()
            },
            have_meters: false,
            strip_paths: Arc::from([]),
            play: Box::default(),
            have_play: false,
            session: Arc::from([]),
        }
    }

    /// Preallocate for `slots` slots and the meter strips named by `strip_paths` (see
    /// [`strip_paths`]).
    #[must_use]
    pub fn for_show(slots: usize, layout: &StripLayout) -> Self {
        let strips = layout.paths.len();
        let mut rb = Self {
            strip_paths: Arc::clone(&layout.paths),
            play: vec![PlayState::default(); strips].into_boxed_slice(),
            session: Arc::clone(&layout.session),
            ..Self::with_capacity(slots)
        };
        rb.meters.strips = vec![StripMeter::default(); strips].into_boxed_slice();
        rb
    }

    /// Copies the mixer's clip launch state (Render, tick end). RT-safe: bounded copy, no
    /// allocation; a mixer of another strip count is ignored.
    pub fn fill_play(&mut self, mixer: &MixerRt) {
        if mixer.program().strips.len() != self.play.len() {
            self.have_play = false;
            return;
        }
        for (i, p) in self.play.iter_mut().enumerate() {
            *p = mixer.play_state(u16::try_from(i).unwrap_or(u16::MAX));
        }
        self.have_play = true;
    }

    /// The session grid of this readback (allocates; Control thread only).
    fn session_msgs(&self) -> Vec<TrackSessionMsg> {
        if !self.have_play {
            return Vec::new();
        }
        self.session
            .iter()
            .filter_map(|s| {
                let p = self.play.get(usize::from(s.strip))?;
                let (queued, stopping, queued_at_beat) = match p.pending {
                    Some((0, at)) => (None, true, Some(at)),
                    Some((v, at)) => (Some(u32::from(v - 1)), false, Some(at)),
                    None => (None, false, None),
                };
                Some(TrackSessionMsg {
                    track: s.track.clone(),
                    playing: p.playing.checked_sub(1).map(u32::from),
                    queued,
                    stopping,
                    queued_at_beat,
                })
            })
            .collect()
    }

    /// The power meters (04 §6.5) of the frame the colour pass just encoded for `plan`: the
    /// limiter's sums and gains (CPU pass, or the GPU readback it adopted). RT-safe: bounded,
    /// no allocation.
    pub fn fill_power(&mut self, limiter: &LimiterState, plan: &PowerPlan) {
        self.meters.power_len = limiter.meters(plan, &mut self.meters.power);
    }

    /// Copies this frame's strip meters (Render, tick end; the power meters are filled by
    /// [`Self::fill_power`]). RT-safe: bounded copy, no allocation; a block of another strip
    /// count (an epoch this buffer was not sized for) is ignored.
    pub fn fill_meters(&mut self, meters: Option<&MeterBlock>) {
        match meters {
            Some(m) if m.strips.len() == self.meters.strips.len() => {
                self.meters.strips.copy_from_slice(&m.strips);
                self.meters.master_pre = m.master_pre;
                self.meters.master_post = m.master_post;
                self.have_meters = true;
            }
            _ => self.have_meters = false,
        }
    }

    /// Number of slots this buffer holds.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.resolved.len()
    }

    /// Fills the buffer from Render's slot table (tick end). Real-time safe: no allocation, no
    /// lock; slots beyond [`Self::capacity`] are ignored (Control replaces the buffer before
    /// it installs an epoch with a different slot count).
    pub fn fill(
        &mut self,
        epoch: Epoch,
        frame: FrameIndex,
        frame_time: MonoNs,
        slots: &[SlotState],
        transport: TransportSnapshot,
    ) {
        self.epoch = epoch;
        self.frame = frame;
        self.frame_time = frame_time;
        self.transport = Some(transport);
        self.live_mask.fill(0);
        self.arr_mask.fill(0);
        let mut bta = false;
        for (i, (s, out)) in slots.iter().zip(self.resolved.iter_mut()).enumerate() {
            *out = s.resolved;
            let (word, bit) = (i / 64, 1u64 << (i % 64));
            if s.live_active
                && let Some(w) = self.live_mask.get_mut(word)
            {
                *w |= bit;
            }
            if s.arr_overridden {
                bta = true;
                if let Some(w) = self.arr_mask.get_mut(word) {
                    *w |= bit;
                }
            }
        }
        self.bta_needed = bta;
    }

    /// Immutable API view (allocates; Control thread only).
    #[must_use]
    pub fn to_snapshot(&self) -> ReadbackSnapshot {
        let transport = self.transport.as_ref().map_or_else(
            || TransportView {
                at_ns: self.frame_time.0,
                ..TransportView::default()
            },
            |t| TransportView {
                playing: t.state == PlayStateTag::Playing,
                bpm: t.bpm,
                beat: t.pos.beats,
                at_ns: self.frame_time.0,
            },
        );
        let levels = |m: &StripMeter| MeterLevels {
            mean: m.mean,
            peak: m.peak,
            color: m.color_avg,
        };
        let strips_ok = self.have_meters && self.strip_paths.len() == self.meters.strips.len();
        let power: Vec<PsuMeterMsg> = self
            .meters
            .power()
            .iter()
            .map(|m| PsuMeterMsg {
                psu: lux_model::doc::output::PsuId::from_u128(m.psu).to_string(),
                est_a: m.est_a,
                out_a: m.out_a,
                gain_min: m.gain_min,
                limiting: m.limiting,
                est_w: m.est_w,
            })
            .collect();
        let meters = (strips_ok || !power.is_empty()).then(|| {
            let (strips, master_pre, master_post) = if strips_ok {
                (
                    self.strip_paths
                        .iter()
                        .zip(self.meters.strips.iter())
                        // Unnamed strips (the master, metered as `master_pre` /
                        // `master_post`) are not listed.
                        .filter(|(path, _)| !path.is_empty())
                        .map(|(path, m)| StripMeterMsg {
                            path: path.clone(),
                            levels: levels(m),
                        })
                        .collect(),
                    levels(&self.meters.master_pre),
                    levels(&self.meters.master_post),
                )
            } else {
                let zero = levels(&StripMeter::default());
                (Vec::new(), zero, zero)
            };
            Arc::new(MetersMsg {
                epoch: self.epoch.0,
                strips,
                master_pre,
                master_post,
                power,
            })
        });
        ReadbackSnapshot {
            meters,
            session: self.session_msgs().into(),
            epoch: self.epoch,
            frame: self.frame,
            frame_time: self.frame_time,
            resolved: Arc::from(&*self.resolved),
            live_mask: Arc::from(&*self.live_mask),
            arr_mask: Arc::from(&*self.arr_mask),
            transport,
        }
    }
}

/// Render's end of the C8 triple buffer.
pub type ReadbackInput = triple_buffer::Input<Readback>;
/// Control's end of the C8 triple buffer.
pub type ReadbackOutput = triple_buffer::Output<Readback>;

/// Creates the C8 triple buffer for an epoch with `slots` slots (Control; allocates).
#[must_use]
pub fn readback_buffer(slots: usize) -> (ReadbackInput, ReadbackOutput) {
    triple_buffer::triple_buffer(&Readback::with_capacity(slots))
}

/// [`readback_buffer`] with meters and launch state for the strips of `layout`.
#[must_use]
pub fn readback_buffer_for(slots: usize, layout: &StripLayout) -> (ReadbackInput, ReadbackOutput) {
    triple_buffer::triple_buffer(&Readback::for_show(slots, layout))
}

/// The content strips that launch clips (a play program with a launch slot), in strip order.
#[must_use]
pub fn session_strips(program: &MixerProgram) -> Arc<[SessionStrip]> {
    program
        .strips
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let track = s.track?;
            // Only tracks with real clip slots launch (an M0 fixed clip always plays).
            s.play.as_ref()?.slot_launch?;
            Some(SessionStrip {
                strip: u16::try_from(i).ok()?,
                track: track.to_string(),
            })
        })
        .collect()
}

/// Document path of each strip of `program`, in meter order (empty for the master strip,
/// which [`MetersMsg`] reports as `master_pre` / `master_post` instead of a strip).
#[must_use]
pub fn strip_paths(program: &MixerProgram) -> Arc<[String]> {
    program
        .strips
        .iter()
        .map(|s| match (s.kind, s.track, s.bus) {
            (StripKind::Bus, _, Some(b)) => format!("/buses/{b}"),
            // The master strip's own meter slot is never filled: the master is metered as
            // `master_pre` / `master_post`, so it gets no path and is not listed.
            (StripKind::Master, _, _) => String::new(),
            (_, Some(t), _) => format!("/tracks/{t}"),
            _ => String::new(),
        })
        .collect()
}

/// Control-side republisher of the C8 readback (01 §5.6): turns the newest Render readback
/// into an immutable [`ReadbackSnapshot`] behind an `ArcSwapOption` at most every
/// [`READBACK_PUBLISH_INTERVAL`]. The API reads [`ReadbackPublisher::shared`] lock-free.
#[derive(Debug)]
pub struct ReadbackPublisher {
    latest: Arc<ArcSwapOption<ReadbackSnapshot>>,
    interval: Duration,
    last: Option<Instant>,
    last_key: Option<(Epoch, FrameIndex)>,
}

impl Default for ReadbackPublisher {
    fn default() -> Self {
        Self::new(READBACK_PUBLISH_INTERVAL)
    }
}

impl ReadbackPublisher {
    /// Publisher with a custom minimum interval (tests use virtual time).
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            latest: Arc::new(ArcSwapOption::empty()),
            interval,
            last: None,
            last_key: None,
        }
    }

    /// The shared cell the API reads (`EngineHandle::readback`).
    #[must_use]
    pub fn shared(&self) -> Arc<ArcSwapOption<ReadbackSnapshot>> {
        Arc::clone(&self.latest)
    }

    /// Latest published snapshot.
    #[must_use]
    pub fn latest(&self) -> Option<Arc<ReadbackSnapshot>> {
        self.latest.load_full()
    }

    /// Whether a poll at `now` may publish (rate limit), so callers can skip reading the
    /// triple buffer entirely in between.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|t| now.saturating_duration_since(t) >= self.interval)
    }

    /// Republishes `rb` if the rate limit allows and it is newer than the last published one.
    /// Returns `true` if a new snapshot was stored. Allocates (Control thread only).
    pub fn offer(&mut self, rb: &Readback, now: Instant) -> bool {
        if !self.due(now) {
            return false;
        }
        let key = (rb.epoch, rb.frame);
        if self.last_key == Some(key) {
            return false;
        }
        self.latest.store(Some(Arc::new(rb.to_snapshot())));
        self.last = Some(now);
        self.last_key = Some(key);
        true
    }

    /// Clears the view (project closed / engine stopped).
    pub fn clear(&mut self) {
        self.latest.store(None);
        self.last_key = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_copies_values_and_transport() {
        let mut rb = Readback::with_capacity(70);
        rb.epoch = Epoch(3);
        rb.frame = FrameIndex(9);
        rb.frame_time = MonoNs(1234);
        rb.resolved[69] = [1.0, 2.0, 3.0, 4.0];
        rb.live_mask[1] = 0b10;
        let snap = rb.to_snapshot();
        assert_eq!(snap.epoch, Epoch(3));
        assert_eq!(snap.resolved.len(), 70);
        assert_eq!(snap.resolved[69], [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(snap.live_mask.len(), 2);
        assert_eq!(snap.live_mask[1], 0b10);
        assert!(!snap.transport.playing);
        assert_eq!(snap.transport.at_ns, 1234);
        assert!(snap.meters.is_none());
    }

    #[test]
    fn meters_are_copied_and_named() {
        let layout = StripLayout {
            paths: Arc::from(vec!["/tracks/a".to_owned(), String::new()]),
            session: Arc::from([]),
        };
        let mut rb = Readback::for_show(2, &layout);
        let m = |v: f32| StripMeter {
            mean: v,
            peak: 2.0 * v,
            color_avg: [v; 3],
        };
        let block = MeterBlock {
            strips: vec![m(0.25), m(0.0)].into_boxed_slice(),
            master_pre: m(0.5),
            master_post: m(0.75),
            ..MeterBlock::default()
        };
        rb.fill_meters(Some(&block));
        let snap = rb.to_snapshot();
        let got = snap.meters.expect("meters");
        assert_eq!(got.strips[0].path, "/tracks/a");
        assert_eq!(got.strips[0].levels.peak, 0.5);
        assert_eq!(
            got.strips.len(),
            1,
            "the unnamed master strip is not listed"
        );
        assert_eq!(got.master_post.mean, 0.75);
        // Another epoch's strip count is ignored, never partially copied.
        rb.fill_meters(Some(&MeterBlock::default()));
        assert!(rb.to_snapshot().meters.is_none());
    }

    #[test]
    fn power_meters_are_filled_and_named_by_psu_id() {
        use lux_color::power::{PolicyRt, PsuRt, ZoneMode, ZoneRt};
        let psu = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdefu128;
        let plan = PowerPlan {
            zones: vec![ZoneRt {
                id: 7,
                psu: 0,
                limit_ma: f32::INFINITY,
                quiescent_ma: 0.0,
                policy: PolicyRt::Proportional,
                mode: ZoneMode::Full,
                fuses: 0..0,
            }]
            .into(),
            psus: vec![PsuRt {
                id: psu,
                voltage_v: 5.0,
                limit_ma: 1000.0,
                policy: PolicyRt::Proportional,
                enabled: true,
                zones: 0..1,
            }]
            .into(),
            psu_zones: vec![0].into(),
            release_s: 0.5,
            ..PowerPlan::default()
        };
        let mut limiter = LimiterState::new();
        limiter.adopt(&plan);
        // 2 A on a 1 A PSU: the limiter halves it.
        limiter.begin_sums()[0] = 2000 * 16;
        limiter.update(&plan, 1.0 / 60.0);
        let layout = StripLayout {
            paths: Arc::from(Vec::<String>::new()),
            session: Arc::from([]),
        };
        let mut rb = Readback::for_show(1, &layout);
        rb.fill_power(&limiter, &plan);
        let snap = rb.to_snapshot();
        let got = snap.meters.expect("meters with power");
        assert_eq!(got.power.len(), 1);
        let m = &got.power[0];
        assert_eq!(
            m.psu,
            lux_model::doc::output::PsuId::from_u128(psu).to_string()
        );
        assert!(
            (m.est_a - 2.0).abs() < 1e-4 && (m.out_a - 1.0).abs() < 1e-3,
            "{m:?}"
        );
        assert!(
            (m.est_w - 10.0).abs() < 1e-3 && m.limiting && m.gain_min < 0.51,
            "{m:?}"
        );
        // A plan without PSUs publishes no power meters.
        rb.fill_power(&limiter, &PowerPlan::default());
        assert!(rb.to_snapshot().meters.is_none());
    }

    #[test]
    fn publisher_rate_limits_and_dedupes() {
        let mut p = ReadbackPublisher::new(Duration::from_millis(33));
        let t0 = Instant::now();
        let mut rb = Readback::with_capacity(4);
        assert!(p.offer(&rb, t0));
        rb.frame = FrameIndex(1);
        assert!(
            !p.offer(&rb, t0 + Duration::from_millis(10)),
            "rate limited"
        );
        assert!(p.offer(&rb, t0 + Duration::from_millis(40)));
        assert!(
            !p.offer(&rb, t0 + Duration::from_millis(80)),
            "same frame is not republished"
        );
        assert_eq!(p.latest().map(|s| s.frame), Some(FrameIndex(1)));
        p.clear();
        assert!(p.latest().is_none());
    }
}
