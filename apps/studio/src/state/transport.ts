/**
 * Transport interpolation (07 §4.8): the playhead, clip progress and
 * quantized blinking are computed locally at display rate from ≤ 30 Hz
 * `live.state.transport` snapshots (06 §7.2 + 07 R5 `at_ns`, f64 `beat`).
 *
 * A new snapshot that disagrees with the running prediction by more than 1/16
 * beat (or changes play state) snaps; smaller errors are slewed out over
 * 100 ms so network jitter never makes the playhead jump.
 */

import { type EngineClock, type TransportSnap } from '@/net';

export const SNAP_THRESHOLD_BEATS = 1 / 16;
export const SLEW_MS = 100;

export class TransportModel {
  beat = 0;
  bpm = 120;
  playing = false;
  /** Engine `MonoNs` at which `beat` was true. */
  atNs = 0;
  /**
   * Meter for bar.beat display. The M1 engine publishes no time signature
   * (`TransportSnap` has none; 06 §7.2 meter arrives with the arrangement), so
   * the display uses 4/4.
   */
  readonly timeSig: { readonly num: number; readonly den: number } = { num: 4, den: 4 };
  /** True once a snapshot was received. */
  known = false;

  private slewBeats = 0;
  private slewStartMs = 0;

  /** Beat position at local time `nowMs` (default `performance.now()`). */
  beatNow(clock: EngineClock, nowMs: number = performance.now()): number {
    return this.rawBeatAt(clock, nowMs) + this.slewAt(nowMs);
  }

  onSnapshot(s: TransportSnap, clock: EngineClock, nowMs: number = performance.now()): void {
    const before = this.known ? this.beatNow(clock, nowMs) : Number.NaN;
    const wasPlaying = this.playing;
    // f64 fields are `null` when the engine had no finite value (serde writes NaN as null):
    // keep the last known one rather than inventing a position or tempo.
    if (s.beat !== null) this.beat = s.beat;
    if (s.bpm !== null) this.bpm = s.bpm;
    this.playing = s.playing;
    this.atNs = s.at_ns;
    const after = this.rawBeatAt(clock, nowMs);
    const err = before - after;
    if (!this.known || wasPlaying !== s.playing || !Number.isFinite(err) || Math.abs(err) > SNAP_THRESHOLD_BEATS) {
      this.slewBeats = 0;
    } else {
      this.slewBeats = err;
      this.slewStartMs = nowMs;
    }
    this.known = true;
  }

  private rawBeatAt(clock: EngineClock, nowMs: number): number {
    if (!this.playing) return this.beat;
    return this.beat + ((clock.engineNsAt(nowMs) - this.atNs) * this.bpm) / 60e9;
  }

  private slewAt(nowMs: number): number {
    if (this.slewBeats === 0) return 0;
    const k = 1 - (nowMs - this.slewStartMs) / SLEW_MS;
    return k <= 0 ? 0 : this.slewBeats * k;
  }
}
