/**
 * Reconnect backoff (07 §4.2): 250 ms, doubling, capped at 5 s, with ±20 %
 * jitter so a room full of tablets does not reconnect in lockstep.
 */
export interface BackoffPolicy {
  readonly baseMs: number;
  readonly maxMs: number;
  readonly factor: number;
  /** Fractional jitter: the delay is scaled by a uniform factor in [1 − j, 1 + j]. */
  readonly jitter: number;
}

export const DEFAULT_BACKOFF: BackoffPolicy = { baseMs: 250, maxMs: 5000, factor: 2, jitter: 0.2 };

/** Delay before reconnect attempt `attempt` (1-based); `random` returns [0, 1). */
export function backoffDelay(attempt: number, random: () => number, policy: BackoffPolicy = DEFAULT_BACKOFF): number {
  const n = Math.max(1, Math.floor(attempt));
  const raw = Math.min(policy.maxMs, policy.baseMs * policy.factor ** (n - 1));
  const scale = 1 - policy.jitter + 2 * policy.jitter * random();
  return Math.round(raw * scale);
}
