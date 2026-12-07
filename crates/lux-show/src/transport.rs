//! The transport (06 §7, errata E1: single owner).
//!
//! [`TransportState`] lives in `RtState`; its single writer is the Render thread, which applies
//! `ControlEvent::Transport` payloads at tick step 1a ([`TransportState::apply`]) and advances it
//! at step 1b ([`TransportState::advance`]) before publishing a [`TransportSnapshot`] (errata E19).
//! Everything here is `Copy`, allocation-free and RT-safe.
//!
//! # Two axes, one struct (06 §7.2)
//!
//! * **Song position** (`pos`, 06): advanced from the active [`TransportSource`]. In M0 the only
//!   source is [`TransportSource::Internal`]: `pos.secs = song_anchor.secs + rate · (t −
//!   song_anchor_mono)` while playing.
//! * **Beat timeline** (05 §8.1 semantics, absorbed per errata E1): a piecewise-linear anchor,
//!   `beat_at(t) = anchor_beat + (t − anchor_mono) · bpm_eff / 60e9` while playing and
//!   `anchor_beat` while stopped. Tempo changes re-anchor, so the beat never jumps.
//!
//! # M0 subset (06 M0, errata unified M0 scope)
//!
//! Internal source, constant BPM (set once at construction), 4/4, no nudge (the field exists
//! and stays 0 so [`TransportState::bpm_eff`] has its final meaning), `Play` / `Stop` /
//! `Continue`. Other [`TransportOpTag`]s are reported as [`ApplyOutcome::Unsupported`] and
//! leave the state untouched, so callers can surface a diagnostic. Later sources (Link, MIDI
//! clock, timecode, AudioFollow) extend [`TransportState::advance`] through the `source`
//! match and add their sub-state fields to the same struct without changing these semantics.

use lux_core::rt::{TransportEvent, TransportOpTag};
use lux_core::time::{MonoNs, SongTime};
use lux_graph::TimeInfo;
use serde::{Deserialize, Serialize};

/// Lowest accepted tempo (05 §8.1).
pub const BPM_MIN: f64 = 20.0;
/// Highest accepted tempo (05 §8.1).
pub const BPM_MAX: f64 = 999.0;
/// Tempo used when a non-finite tempo is requested.
pub const BPM_DEFAULT: f64 = 120.0;
/// Upper clamp of [`TimeInfo::dt`] (02 §8.3).
pub const DT_MAX: f32 = 0.1;

const NS_PER_MIN: f64 = 60.0e9;
const NS_PER_SEC: f64 = 1.0e9;

/// Clamps a requested tempo to `[BPM_MIN, BPM_MAX]`; non-finite values map to [`BPM_DEFAULT`].
#[must_use]
pub fn clamp_bpm(bpm: f64) -> f64 {
    if bpm.is_finite() {
        bpm.clamp(BPM_MIN, BPM_MAX)
    } else {
        BPM_DEFAULT
    }
}

/// Signed seconds from `from` to `to` (exact in `i128`, then converted).
#[inline]
fn secs_between(from: MonoNs, to: MonoNs) -> f64 {
    (i128::from(to.0) - i128::from(from.0)) as f64 / NS_PER_SEC
}

/// Timecode source kind (M4).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TcSourceKind {
    /// LTC.
    Ltc,
    /// MTC.
    Mtc,
    /// Art-Net timecode.
    ArtNet,
    /// FPP multisync.
    Fpp,
}

/// Where transport time comes from (errata E1: the single source enum). M0: `Internal` only.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TransportSource {
    /// Engine clock (session tempo, or the tempo map when following it).
    #[default]
    Internal,
    /// Audio follow (05 §8.2).
    AudioFollow,
    /// Audio reference playback clock (06).
    AudioRef,
    /// Ableton Link (05 §8.5).
    Link,
    /// MIDI clock (05 §8.6).
    MidiClock,
    /// External timecode (06 §12).
    Timecode(TcSourceKind),
}

/// Lock state of the active source (05 §8.2). `Internal` is always [`SourceState::Locked`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum SourceState {
    /// Following the source.
    #[default]
    Locked,
    /// Source lost; continuing at the last tempo since the given engine time.
    Flywheel {
        /// When the flywheel started.
        since: MonoNs,
    },
    /// Source unavailable and no tempo to continue with.
    Unavailable,
}

/// Time signature (05 §3.4). M0 is fixed at 4/4.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeSig {
    /// Beats per bar (numerator), ≥ 1.
    pub num: u8,
    /// Note value of one beat (denominator), a power of two ≥ 1.
    pub den: u8,
}

impl TimeSig {
    /// 4/4.
    pub const COMMON: Self = Self { num: 4, den: 4 };

    /// Bar length in quarter-note beats (`num · 4 / den`); degenerate signatures (zero fields)
    /// fall back to 4.
    #[inline]
    #[must_use]
    pub fn quarters_per_bar(self) -> f64 {
        if self.num == 0 || self.den == 0 {
            4.0
        } else {
            f64::from(self.num) * 4.0 / f64::from(self.den)
        }
    }

    /// Length of one signature beat in quarter notes (`4 / den`; 1 for degenerate input).
    #[inline]
    #[must_use]
    pub fn quarters_per_beat(self) -> f64 {
        if self.den == 0 {
            1.0
        } else {
            4.0 / f64::from(self.den)
        }
    }
}

impl Default for TimeSig {
    fn default() -> Self {
        Self::COMMON
    }
}

/// Play state (06 §7.4). M0: `Stopped` / `Playing`; `CountIn` and `Chasing` join later.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub enum PlayState {
    /// Stopped: song and beat time frozen.
    #[default]
    Stopped,
    /// Playing.
    Playing,
}

/// Fieldless play-state tag for snapshots.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PlayStateTag {
    /// Stopped.
    #[default]
    Stopped,
    /// Playing.
    Playing,
}

/// Musical position derived from the beat timeline and the time signature.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct BarPos {
    /// 0-based bar (negative before song zero).
    pub bar: i64,
    /// 0-based signature beat in the bar.
    pub beat: u32,
    /// Fraction of the signature beat, `[0, 1)`.
    pub frac: f32,
}

impl BarPos {
    /// Bar position of `beat` quarter notes under `sig`. Non-finite input maps to the origin.
    #[must_use]
    pub fn from_beats(beat: f64, sig: TimeSig) -> Self {
        if !beat.is_finite() {
            return Self::default();
        }
        let bar_len = sig.quarters_per_bar();
        let bar = (beat / bar_len).floor();
        let in_bar = (beat - bar * bar_len).clamp(0.0, bar_len);
        let beats_in_bar = in_bar / sig.quarters_per_beat();
        let whole = beats_in_bar.floor();
        let max_beat = f64::from(sig.num.max(1) - 1);
        Self {
            // `as` saturates for out-of-range floats.
            bar: bar as i64,
            beat: whole.min(max_beat) as u32,
            frac: (beats_in_bar - whole).clamp(0.0, 1.0 - f64::EPSILON) as f32,
        }
    }
}

/// Result of [`TransportState::apply`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ApplyOutcome {
    /// The state changed.
    Applied,
    /// Valid op, but nothing to do (e.g. `Play` while playing).
    NoChange,
    /// The op is not available in this milestone / for this source; the state is unchanged.
    /// Render reports it (diagnostic / `RtEvent`), it never panics.
    Unsupported,
}

/// Transport state (06 §7.2, M0 subset of fields; the rest join with their features).
/// Lives inside `RtState`; single writer: Render. `Copy`, no heap.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TransportState {
    // --- play state and source ---
    /// Play state.
    pub state: PlayState,
    /// Active source (M0: `Internal`).
    pub source: TransportSource,
    /// Lock state of the source (05 §8.2).
    pub source_state: SourceState,
    // --- song position (06) ---
    /// Position at the presentation time of the current frame.
    pub pos: SongTime,
    /// Position at the previous frame (span start).
    pub prev_pos: SongTime,
    /// Song seconds per engine second (1.0 nominal).
    pub rate: f64,
    /// Engine time at which `song_anchor` holds (Internal-source extrapolation).
    pub song_anchor_mono: MonoNs,
    /// Song position at `song_anchor_mono`.
    pub song_anchor: SongTime,
    /// Bar position of the current frame.
    pub bar: BarPos,
    /// Set for exactly one frame after a start / relocate (02 nodes reset accumulators).
    pub discontinuity: bool,
    /// Discontinuity raised by an event at step 1a, published by the next advance (step 1b).
    pub pending_discontinuity: bool,
    // --- beat timeline (fields absorbed from 05 §8.1; semantics owned by 05) ---
    /// Beat at `anchor_mono`.
    pub anchor_beat: f64,
    /// Engine time of the beat anchor.
    pub anchor_mono: MonoNs,
    /// Nominal tempo in force, `[BPM_MIN, BPM_MAX]`.
    pub bpm: f64,
    /// Temporary rate offset (05 §8.3); never changes `bpm`. Always 0 in M0.
    pub nudge: f32,
    /// Time signature (fixed 4/4 in M0).
    pub time_sig: TimeSig,
    /// True while an arrangement tempo map owns `bpm` (always false in M0).
    pub follow_tempo_map: bool,
    /// Session tempo (restored when map following ends).
    pub session_bpm: f64,
    /// Tap-tempo history for `transport.tap_tempo` events (05 §8.4).
    pub tap: crate::tap_tempo::TapTempo,
}

impl TransportState {
    /// Stopped at song zero, internal source, 4/4, tempo `bpm` (clamped by [`clamp_bpm`]).
    #[must_use]
    pub fn new(bpm: f64) -> Self {
        let bpm = clamp_bpm(bpm);
        Self {
            state: PlayState::Stopped,
            source: TransportSource::Internal,
            source_state: SourceState::Locked,
            pos: SongTime::default(),
            prev_pos: SongTime::default(),
            rate: 1.0,
            song_anchor_mono: MonoNs::ZERO,
            song_anchor: SongTime::default(),
            bar: BarPos::default(),
            discontinuity: false,
            pending_discontinuity: false,
            anchor_beat: 0.0,
            anchor_mono: MonoNs::ZERO,
            bpm,
            nudge: 0.0,
            time_sig: TimeSig::COMMON,
            follow_tempo_map: false,
            session_bpm: bpm,
            tap: crate::tap_tempo::TapTempo::new(),
        }
    }

    /// True while the beat timeline and song position advance (06 §7.2 `is_playing`).
    #[inline]
    #[must_use]
    pub fn is_playing(&self) -> bool {
        matches!(self.state, PlayState::Playing)
    }

    /// Effective tempo `bpm · (1 + nudge)` (05 §8.1).
    #[inline]
    #[must_use]
    pub fn bpm_eff(&self) -> f64 {
        self.bpm * (1.0 + f64::from(self.nudge))
    }

    /// Beat (quarter notes) at engine time `t` (05 §8.1): extrapolated from the anchor while
    /// playing, frozen at `anchor_beat` while stopped.
    #[inline]
    #[must_use]
    pub fn beat_at(&self, t: MonoNs) -> f64 {
        if !self.is_playing() {
            return self.anchor_beat;
        }
        let dt_ns = (i128::from(t.0) - i128::from(self.anchor_mono.0)) as f64;
        self.anchor_beat + dt_ns * self.bpm_eff() / NS_PER_MIN
    }

    /// Song position the internal source dictates at `t` (frozen while stopped).
    fn song_at(&self, t: MonoNs) -> SongTime {
        if !self.is_playing() {
            return self.song_anchor;
        }
        let ds = self.rate * secs_between(self.song_anchor_mono, t);
        SongTime {
            secs: self.song_anchor.secs + ds,
            // Constant tempo, no tempo map in M0: song beats follow seconds linearly.
            beats: self.song_anchor.beats + ds * self.bpm / 60.0,
        }
    }

    /// Re-anchors both axes at `t` so they stay continuous across a state change.
    fn reanchor(&mut self, t: MonoNs) {
        self.anchor_beat = self.beat_at(t);
        self.anchor_mono = t;
        self.song_anchor = self.song_at(t);
        self.song_anchor_mono = t;
    }

    /// Sets the nominal tempo at `now` (tap tempo, 05 §8.4; tempo edits): the beat timeline is
    /// re-anchored first, so the beat position is continuous across the change. The tempo is
    /// clamped with [`clamp_bpm`] and becomes the session tempo too. Returns
    /// [`ApplyOutcome::NoChange`] when the clamped tempo equals the current one, and
    /// [`ApplyOutcome::Unsupported`] while a tempo map owns the tempo. RT-safe.
    pub fn set_bpm(&mut self, bpm: f64, now: MonoNs) -> ApplyOutcome {
        if self.follow_tempo_map {
            return ApplyOutcome::Unsupported;
        }
        let bpm = clamp_bpm(bpm);
        if bpm == self.bpm {
            return ApplyOutcome::NoChange;
        }
        self.reanchor(now);
        self.bpm = bpm;
        self.session_bpm = bpm;
        ApplyOutcome::Applied
    }

    /// Feeds a tap at `now` to `tap` and applies the resulting estimate with
    /// [`set_bpm`](Self::set_bpm). Returns the new tempo when one was applied.
    pub fn tap_tempo(&mut self, tap: &mut crate::tap_tempo::TapTempo, now: MonoNs) -> Option<f64> {
        let bpm = tap.tap(now)?;
        (self.set_bpm(bpm, now) == ApplyOutcome::Applied).then_some(self.bpm)
    }

    /// Applies a transport event (tick step 1a, errata E19). `now` is the presentation time of
    /// the frame being rendered, so a `Play` lands in this tick. RT-safe.
    ///
    /// M0 semantics (06 §7.4):
    /// * `Play` / `Continue` from Stopped: anchors at `now`, starts, flags a discontinuity.
    ///   `Play` with `arg == 1` (play from a position) needs `Locate` and is unsupported.
    /// * `Stop` while playing: song and beat time freeze at `now`.
    /// * `Stop` while stopped (Ableton double stop): return to the start (song zero, beat 0).
    /// * `SetBpm`: [`set_bpm`](Self::set_bpm) with `value` (beat position continuous); a
    ///   non-finite value is rejected as [`ApplyOutcome::Unsupported`].
    /// * `TapTempo`: one tap into [`TransportState::tap`]; once the estimator has a tempo it
    ///   is applied with `set_bpm` (05 §8.4). A tap that yields no new tempo is `NoChange`.
    /// * Every other op: [`ApplyOutcome::Unsupported`] (no locate/nudge/loop yet).
    pub fn apply(&mut self, ev: &TransportEvent, now: MonoNs) -> ApplyOutcome {
        match ev.op {
            TransportOpTag::Play if ev.arg == 1 => ApplyOutcome::Unsupported,
            TransportOpTag::Play | TransportOpTag::Continue => {
                if self.is_playing() {
                    return ApplyOutcome::NoChange;
                }
                // Both anchors are frozen while stopped; re-anchoring at `now` resumes in place.
                self.reanchor(now);
                self.state = PlayState::Playing;
                self.pending_discontinuity = true;
                ApplyOutcome::Applied
            }
            TransportOpTag::Stop => {
                if self.is_playing() {
                    self.reanchor(now);
                    self.state = PlayState::Stopped;
                } else {
                    let at_start =
                        self.song_anchor == SongTime::default() && self.anchor_beat == 0.0;
                    if at_start {
                        return ApplyOutcome::NoChange;
                    }
                    self.song_anchor = SongTime::default();
                    self.song_anchor_mono = now;
                    self.anchor_beat = 0.0;
                    self.anchor_mono = now;
                    self.pending_discontinuity = true;
                }
                ApplyOutcome::Applied
            }
            TransportOpTag::SetBpm if ev.value.is_finite() => self.set_bpm(ev.value, now),
            TransportOpTag::TapTempo => {
                let mut tap = self.tap;
                let applied = self.tap_tempo(&mut tap, now).is_some();
                self.tap = tap;
                if applied {
                    ApplyOutcome::Applied
                } else {
                    ApplyOutcome::NoChange
                }
            }
            _ => ApplyOutcome::Unsupported,
        }
    }

    /// Advances to the presentation time `frame_time` of the current frame (tick step 1b).
    /// RT-safe.
    ///
    /// The internal source never moves backwards: a `frame_time` earlier than the previous one
    /// (clock anomaly) holds the position instead of jumping back (06 §7.5 monotonicity guard).
    pub fn advance(&mut self, frame_time: MonoNs) {
        self.prev_pos = self.pos;
        self.discontinuity = std::mem::take(&mut self.pending_discontinuity);
        match self.source {
            // M0: only the internal source exists; other sources are never selected because
            // no op can select them yet. They fall back to the internal clock (flywheel-like)
            // instead of freezing the show.
            TransportSource::Internal
            | TransportSource::AudioFollow
            | TransportSource::AudioRef
            | TransportSource::Link
            | TransportSource::MidiClock
            | TransportSource::Timecode(_) => {
                let target = self.song_at(frame_time);
                if self.discontinuity || target.secs >= self.pos.secs {
                    self.pos = target;
                }
            }
        }
        self.bar = BarPos::from_beats(self.beat_at(frame_time), self.time_sig);
    }

    /// Read-only snapshot for the frame at `frame_time` (after [`advance`](Self::advance)).
    #[must_use]
    pub fn snapshot(&self, frame_time: MonoNs) -> TransportSnapshot {
        TransportSnapshot {
            state: match self.state {
                PlayState::Playing => PlayStateTag::Playing,
                PlayState::Stopped => PlayStateTag::Stopped,
            },
            source: self.source,
            source_state: self.source_state,
            pos: self.pos,
            rate: self.rate,
            bar: self.bar,
            anchor_beat: self.anchor_beat,
            anchor_mono: self.anchor_mono,
            bpm: self.bpm,
            nudge: self.nudge,
            beat: self.beat_at(frame_time),
            time_sig: self.time_sig,
            frame_time,
            discontinuity: self.discontinuity,
        }
    }
}

impl Default for TransportState {
    fn default() -> Self {
        Self::new(BPM_DEFAULT)
    }
}

/// Read-only transport snapshot published each tick to the graph (`TimeInfo`), the mixer and
/// readback (06 §7.2, M0 subset of fields).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TransportSnapshot {
    /// Play state.
    pub state: PlayStateTag,
    /// Source.
    pub source: TransportSource,
    /// Source lock state.
    pub source_state: SourceState,
    /// Song position.
    pub pos: SongTime,
    /// Rate.
    pub rate: f64,
    /// Bar position.
    pub bar: BarPos,
    /// Beat anchor.
    pub anchor_beat: f64,
    /// Engine time of the beat anchor.
    pub anchor_mono: MonoNs,
    /// Nominal tempo.
    pub bpm: f64,
    /// Nudge.
    pub nudge: f32,
    /// `beat_at(frame_time)`.
    pub beat: f64,
    /// Time signature.
    pub time_sig: TimeSig,
    /// Presentation time of the frame.
    pub frame_time: MonoNs,
    /// Jump this frame.
    pub discontinuity: bool,
}

impl TransportSnapshot {
    /// True while playing.
    #[inline]
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.state == PlayStateTag::Playing
    }

    /// Alias of [`is_playing`](Self::is_playing).
    #[inline]
    #[must_use]
    pub fn playing(&self) -> bool {
        self.is_playing()
    }

    /// Effective tempo `bpm · (1 + nudge)`.
    #[inline]
    #[must_use]
    pub fn bpm_eff(&self) -> f64 {
        self.bpm * (1.0 + f64::from(self.nudge))
    }

    /// Beat at engine time `t` (same formula as [`TransportState::beat_at`]; used with input
    /// timestamps by 05's launch scheduler).
    #[inline]
    #[must_use]
    pub fn beat_at(&self, t: MonoNs) -> f64 {
        if !self.is_playing() {
            return self.anchor_beat;
        }
        let dt_ns = (i128::from(t.0) - i128::from(self.anchor_mono.0)) as f64;
        self.anchor_beat + dt_ns * self.bpm_eff() / NS_PER_MIN
    }

    /// Phase of the current beat within `quantum` quarter notes, `[0, 1)`. Non-positive or
    /// non-finite quanta and non-finite beats give 0.
    #[inline]
    #[must_use]
    pub fn beat_phase(&self, quantum: f64) -> f64 {
        if !(quantum.is_finite() && quantum > 0.0 && self.beat.is_finite()) {
            return 0.0;
        }
        let p = self.beat.rem_euclid(quantum) / quantum;
        // rem_euclid can round up to `quantum` for tiny negative inputs.
        if p >= 1.0 { 0.0 } else { p }
    }

    /// Builds the frame's `TimeInfo` (02 §8.3): `beat`, `bpm = bpm_eff`, `beat_phase =
    /// beat_phase(1)`, `bar_phase = beat_phase(bar length)`, `playing` and `discontinuity` come
    /// from the transport; the caller supplies show time, dt and frame index. `dt` is clamped
    /// to `[0, DT_MAX]` (non-finite → 0).
    ///
    /// M0 has no session player: every clip plays from load, so `clip_t = show_t` and
    /// `clip_beat = beat` (05 §21 M0). The M1 session player overwrites both per instance.
    #[must_use]
    pub fn time_info(&self, show_t: f64, dt: f32, raw_dt: f32, frame: u64) -> TimeInfo {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, DT_MAX)
        } else {
            0.0
        };
        TimeInfo {
            show_t,
            dt,
            raw_dt,
            frame,
            beat: self.beat,
            bpm: self.bpm_eff() as f32,
            beat_phase: self.beat_phase(1.0) as f32,
            bar_phase: self.beat_phase(self.time_sig.quarters_per_bar()) as f32,
            clip_t: show_t,
            clip_beat: self.beat,
            playing: self.is_playing(),
            discontinuity: self.discontinuity,
        }
    }
}

#[cfg(test)]
// Exact float equality is intended here: these tests check values that are
// assigned verbatim from constants (clamps, defaults), not computed ones.
#[allow(clippy::float_cmp_const)]
mod tests {
    use lux_core::rt::SourceTag;
    use proptest::prelude::*;

    use super::*;

    const SEC: u64 = 1_000_000_000;

    fn ev(op: TransportOpTag) -> TransportEvent {
        TransportEvent::simple(op, SourceTag::Script)
    }

    /// One Render tick: events at step 1a, advance at 1b, snapshot.
    fn tick(ts: &mut TransportState, t: MonoNs, events: &[TransportOpTag]) -> TransportSnapshot {
        for &op in events {
            let _ = ts.apply(&ev(op), t);
        }
        ts.advance(t);
        ts.snapshot(t)
    }

    #[test]
    fn new_is_stopped_at_zero() {
        let ts = TransportState::new(128.0);
        let s = ts.snapshot(MonoNs(5 * SEC));
        assert!(!s.is_playing());
        assert_eq!(s.beat, 0.0);
        assert_eq!(s.bpm, 128.0);
        assert_eq!(s.time_sig, TimeSig::COMMON);
        assert_eq!(s.source, TransportSource::Internal);
    }

    #[test]
    fn bpm_is_clamped() {
        assert_eq!(TransportState::new(5.0).bpm, BPM_MIN);
        assert_eq!(TransportState::new(5000.0).bpm, BPM_MAX);
        assert_eq!(TransportState::new(f64::NAN).bpm, BPM_DEFAULT);
        assert_eq!(TransportState::new(f64::INFINITY).bpm, BPM_DEFAULT);
    }

    #[test]
    fn play_advances_beats_at_tempo() {
        let mut ts = TransportState::new(120.0);
        let t0 = MonoNs(10 * SEC);
        let s = tick(&mut ts, t0, &[TransportOpTag::Play]);
        assert!(s.is_playing());
        assert!(s.discontinuity, "start flags a discontinuity");
        assert_eq!(s.beat, 0.0);

        let s = tick(&mut ts, MonoNs(t0.0 + SEC / 2), &[]);
        assert!(!s.discontinuity, "flag lasts one frame");
        assert!((s.beat - 1.0).abs() < 1e-12, "120 BPM: 1 beat per 0.5 s");
        assert!((s.pos.secs - 0.5).abs() < 1e-12);
        assert!((s.pos.beats - 1.0).abs() < 1e-12);

        let s = tick(&mut ts, MonoNs(t0.0 + 3 * SEC), &[]);
        assert!((s.beat - 6.0).abs() < 1e-12);
        assert_eq!(
            s.bar,
            BarPos {
                bar: 1,
                beat: 2,
                frac: 0.0
            }
        );
    }

    #[test]
    fn stop_freezes_and_play_resumes_continuously() {
        let mut ts = TransportState::new(60.0);
        tick(&mut ts, MonoNs(0), &[TransportOpTag::Play]);
        let s = tick(&mut ts, MonoNs(2 * SEC), &[TransportOpTag::Stop]);
        assert!(!s.is_playing());
        assert!((s.beat - 2.0).abs() < 1e-12);
        let s = tick(&mut ts, MonoNs(7 * SEC), &[]);
        assert!((s.beat - 2.0).abs() < 1e-12, "frozen while stopped");
        assert!((s.pos.secs - 2.0).abs() < 1e-12);
        assert!(!s.discontinuity);

        let s = tick(&mut ts, MonoNs(8 * SEC), &[TransportOpTag::Continue]);
        assert!(s.is_playing());
        assert!((s.beat - 2.0).abs() < 1e-12, "resumes where it stopped");
        let s = tick(&mut ts, MonoNs(9 * SEC), &[]);
        assert!((s.beat - 3.0).abs() < 1e-12);
        assert!((s.pos.secs - 3.0).abs() < 1e-12);
    }

    #[test]
    fn double_stop_returns_to_start() {
        let mut ts = TransportState::new(120.0);
        tick(&mut ts, MonoNs(0), &[TransportOpTag::Play]);
        tick(&mut ts, MonoNs(SEC), &[TransportOpTag::Stop]);
        let s = tick(&mut ts, MonoNs(2 * SEC), &[TransportOpTag::Stop]);
        assert_eq!(s.beat, 0.0);
        assert_eq!(s.pos, SongTime::default());
        assert!(s.discontinuity);
        assert_eq!(
            ts.apply(&ev(TransportOpTag::Stop), MonoNs(3 * SEC)),
            ApplyOutcome::NoChange
        );
    }

    #[test]
    fn set_bpm_keeps_the_beat_continuous() {
        let mut ts = TransportState::new(120.0);
        tick(&mut ts, MonoNs(0), &[TransportOpTag::Play]);
        let t1 = MonoNs(2 * SEC);
        let before = ts.beat_at(t1);
        assert_eq!(ts.set_bpm(60.0, t1), ApplyOutcome::Applied);
        assert!((ts.beat_at(t1) - before).abs() < 1e-9);
        assert!((ts.beat_at(MonoNs(3 * SEC)) - (before + 1.0)).abs() < 1e-9);
        assert_eq!(ts.set_bpm(60.0, t1), ApplyOutcome::NoChange);
        assert_eq!(ts.session_bpm, 60.0);
        let mut tap = crate::tap_tempo::TapTempo::new();
        assert_eq!(ts.tap_tempo(&mut tap, MonoNs(4 * SEC)), None);
        assert_eq!(
            ts.tap_tempo(&mut tap, MonoNs(4 * SEC + SEC / 2)),
            Some(120.0)
        );
        assert_eq!(ts.bpm, 120.0);
    }

    #[test]
    fn outcomes() {
        let mut ts = TransportState::new(120.0);
        let t = MonoNs(SEC);
        assert_eq!(
            ts.apply(&ev(TransportOpTag::Play), t),
            ApplyOutcome::Applied
        );
        assert_eq!(
            ts.apply(&ev(TransportOpTag::Play), t),
            ApplyOutcome::NoChange
        );
        let before = ts;
        for op in [
            TransportOpTag::Locate,
            TransportOpTag::Nudge,
            TransportOpTag::SetLoop,
        ] {
            assert_eq!(ts.apply(&ev(op), t), ApplyOutcome::Unsupported, "{op:?}");
        }
        let mut from = ev(TransportOpTag::Play);
        from.arg = 1;
        from.value = 10.0;
        assert_eq!(ts.apply(&from, t), ApplyOutcome::Unsupported);
        assert_eq!(ts, before, "unsupported ops leave the state untouched");
    }

    #[test]
    fn set_bpm_and_tap_tempo_events_apply() {
        let mut ts = TransportState::new(120.0);
        let mut e = ev(TransportOpTag::SetBpm);
        e.value = 90.0;
        assert_eq!(ts.apply(&e, MonoNs(SEC)), ApplyOutcome::Applied);
        assert_eq!(ts.bpm, 90.0);
        e.value = f64::NAN;
        assert_eq!(ts.apply(&e, MonoNs(SEC)), ApplyOutcome::Unsupported);
        assert_eq!(ts.bpm, 90.0);
        // Taps every 0.4 s → 150 BPM once the estimator has an interval.
        let tap = ev(TransportOpTag::TapTempo);
        assert_eq!(ts.apply(&tap, MonoNs(2 * SEC)), ApplyOutcome::NoChange);
        for k in 1..4u64 {
            ts.apply(&tap, MonoNs(2 * SEC + k * 400_000_000));
        }
        assert_eq!(ts.bpm, 150.0);
    }

    #[test]
    fn clock_going_backwards_holds_position() {
        let mut ts = TransportState::new(120.0);
        tick(&mut ts, MonoNs(10 * SEC), &[TransportOpTag::Play]);
        let a = tick(&mut ts, MonoNs(11 * SEC), &[]);
        let b = tick(&mut ts, MonoNs(10 * SEC + SEC / 2), &[]);
        assert_eq!(a.pos, b.pos);
    }

    #[test]
    fn time_info_fields() {
        let mut ts = TransportState::new(120.0);
        tick(&mut ts, MonoNs(0), &[TransportOpTag::Play]);
        // 2.25 s at 120 BPM = 4.5 beats: bar 1, beat 0, half-way.
        let s = tick(&mut ts, MonoNs(2 * SEC + SEC / 4), &[]);
        let ti = s.time_info(7.0, 1.0 / 60.0, 1.0 / 60.0, 42);
        assert!((ti.beat - 4.5).abs() < 1e-12);
        assert_eq!(ti.bpm, 120.0);
        assert!((ti.beat_phase - 0.5).abs() < 1e-6);
        assert!((ti.bar_phase - 0.125).abs() < 1e-6);
        assert!(ti.playing);
        assert!(!ti.discontinuity);
        assert_eq!(ti.frame, 42);
        assert_eq!(ti.show_t, 7.0);
        assert_eq!(ti.clip_t, 7.0);
        assert!((ti.clip_beat - 4.5).abs() < 1e-12);

        assert_eq!(s.time_info(0.0, 5.0, 5.0, 0).dt, DT_MAX);
        assert_eq!(s.time_info(0.0, -1.0, -1.0, 0).dt, 0.0);
        assert_eq!(s.time_info(0.0, f32::NAN, f32::NAN, 0).dt, 0.0);
    }

    #[test]
    fn bar_pos_and_phase_edge_cases() {
        assert_eq!(
            BarPos::from_beats(-1.0, TimeSig::COMMON),
            BarPos {
                bar: -1,
                beat: 3,
                frac: 0.0
            }
        );
        assert_eq!(
            BarPos::from_beats(f64::NAN, TimeSig::COMMON),
            BarPos::default()
        );
        let six_eight = TimeSig { num: 6, den: 8 };
        assert_eq!(six_eight.quarters_per_bar(), 3.0);
        assert_eq!(
            BarPos::from_beats(3.75, six_eight),
            BarPos {
                bar: 1,
                beat: 1,
                frac: 0.5
            }
        );
        let mut snap = TransportState::new(120.0).snapshot(MonoNs::ZERO);
        snap.beat = -1e-18;
        let p = snap.beat_phase(1.0);
        assert!((0.0..1.0).contains(&p));
        assert_eq!(snap.beat_phase(0.0), 0.0);
        assert_eq!(snap.beat_phase(f64::NAN), 0.0);
    }

    #[derive(Clone, Debug)]
    enum Step {
        Play,
        Stop,
        Wait(u64),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            1 => Just(Step::Play),
            1 => Just(Step::Stop),
            6 => (1u64..200_000_000).prop_map(Step::Wait),
        ]
    }

    proptest! {
        /// Invariant T1 (05 §8.1 / 06 §7.2): without relocation, beat time is non-decreasing,
        /// advances by exactly dt·bpm/60 while playing and is frozen while stopped. Song
        /// position follows the same rules. (Double stop is an explicit return to start.)
        #[test]
        fn t1_beat_continuity(bpm in 20.0f64..999.0, start in 0u64..1_000_000_000_000,
                              steps in proptest::collection::vec(step(), 1..64)) {
            let mut ts = TransportState::new(bpm);
            let mut t = start;
            let mut prev = tick(&mut ts, MonoNs(t), &[]);
            for s in steps {
                let mut ops: &[TransportOpTag] = &[];
                let mut dt = 0;
                match s {
                    Step::Play => ops = &[TransportOpTag::Play],
                    // Only stop while playing: a second stop is an explicit relocate.
                    Step::Stop if ts.is_playing() => ops = &[TransportOpTag::Stop],
                    Step::Stop => {}
                    Step::Wait(ns) => dt = ns,
                }
                t += dt;
                let was_playing = ts.is_playing();
                let cur = tick(&mut ts, MonoNs(t), ops);
                let d_beat = cur.beat - prev.beat;
                prop_assert!(d_beat >= -1e-9, "beat went backwards: {d_beat}");
                if was_playing {
                    let expect = dt as f64 * bpm / 60e9;
                    prop_assert!((d_beat - expect).abs() <= 1e-9 * (1.0 + cur.beat.abs()),
                        "d_beat {d_beat} expect {expect}");
                    prop_assert!((cur.pos.secs - prev.pos.secs - dt as f64 / 1e9).abs()
                        <= 1e-9 * (1.0 + cur.pos.secs.abs()));
                } else {
                    prop_assert!(d_beat.abs() <= 1e-12);
                    prop_assert_eq!(cur.pos, prev.pos);
                }
                prop_assert!((cur.pos.beats - cur.beat).abs() <= 1e-6 * (1.0 + cur.beat.abs()),
                    "song beats and beat timeline coincide without a tempo map");
                let ti = cur.time_info(0.0, 0.0, 0.0, 0);
                prop_assert!((0.0..1.0).contains(&ti.beat_phase));
                prop_assert!((0.0..1.0).contains(&ti.bar_phase));
                prev = cur;
            }
        }
    }
}
