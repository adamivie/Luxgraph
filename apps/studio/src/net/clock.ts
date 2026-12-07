/**
 * Engine clock model (07 §4.8): maps local `performance.now()` to the engine's
 * `MonoNs`, estimated from `sys.ping {t} → {t, server_ns}` round trips.
 *
 * NTP-style: of the last 8 samples the one with the smallest RTT has the least
 * queueing asymmetry, so its midpoint gives the offset. Drift (ppm) between the
 * two clocks is an EWMA over successive best-offset estimates at least 1 s
 * apart, clamped to ±500 ppm (crystal tolerances are ≪ that; larger values are
 * measurement noise or a clock jump).
 */

export interface ClockSample {
  /** Local ms when the ping was sent. */
  readonly t0: number;
  /** Local ms when the reply arrived. */
  readonly t1: number;
  /** Engine `MonoNs` when the engine handled the ping. */
  readonly serverNs: number;
}

const WINDOW = 8;
const MAX_DRIFT_PPM = 500;
const DRIFT_ALPHA = 0.2;
const MIN_DRIFT_SPAN_MS = 1000;

export class EngineClock {
  private readonly samples: ClockSample[] = [];
  private offsetNs = 0;
  private refMs = 0;
  private driftPpm = 0;
  private synced = false;
  private lastBestRefMs = 0;
  private lastBestOffsetNs = 0;
  private lastRtt = Number.NaN;

  /** True once at least one sample was taken. */
  get isSynced(): boolean {
    return this.synced;
  }

  /** RTT of the most recent sample, ms (NaN before the first). */
  get rttMs(): number {
    return this.lastRtt;
  }

  /** Smallest RTT in the window, ms (NaN before the first sample). */
  get minRttMs(): number {
    let m = Number.POSITIVE_INFINITY;
    for (const s of this.samples) m = Math.min(m, s.t1 - s.t0);
    return this.samples.length === 0 ? Number.NaN : m;
  }

  get drift(): number {
    return this.driftPpm;
  }

  update(sample: ClockSample): void {
    const rtt = sample.t1 - sample.t0;
    if (!(rtt >= 0) || !Number.isFinite(sample.serverNs)) return;
    this.lastRtt = rtt;
    this.samples.push(sample);
    if (this.samples.length > WINDOW) this.samples.shift();

    let best = sample;
    for (const s of this.samples) if (s.t1 - s.t0 < best.t1 - best.t0) best = s;
    const mid = (best.t0 + best.t1) / 2;
    const offset = best.serverNs - mid * 1e6;

    if (this.synced) {
      const span = mid - this.lastBestRefMs;
      if (span >= MIN_DRIFT_SPAN_MS) {
        const inst = ((offset - this.lastBestOffsetNs) / (span * 1e6)) * 1e6;
        const clamped = Math.max(-MAX_DRIFT_PPM, Math.min(MAX_DRIFT_PPM, inst));
        this.driftPpm += DRIFT_ALPHA * (clamped - this.driftPpm);
        this.lastBestRefMs = mid;
        this.lastBestOffsetNs = offset;
      }
    } else {
      this.lastBestRefMs = mid;
      this.lastBestOffsetNs = offset;
    }
    this.offsetNs = offset;
    this.refMs = mid;
    this.synced = true;
  }

  /** Engine `MonoNs` corresponding to local time `localMs`. */
  engineNsAt(localMs: number): number {
    return localMs * 1e6 + this.offsetNs + this.driftPpm * (localMs - this.refMs);
  }

  /** Local ms corresponding to engine time `engineNs` (inverse of {@link engineNsAt}). */
  localMsAt(engineNs: number): number {
    // engineNs = l·1e6 + off + d·(l − ref)  ⇒  l = (engineNs − off + d·ref) / (1e6 + d)
    return (engineNs - this.offsetNs + this.driftPpm * this.refMs) / (1e6 + this.driftPpm);
  }

  /** Forget all samples (new engine process: its MonoNs origin changed). */
  reset(): void {
    this.samples.length = 0;
    this.offsetNs = 0;
    this.refMs = 0;
    this.driftPpm = 0;
    this.synced = false;
    this.lastRtt = Number.NaN;
  }
}
