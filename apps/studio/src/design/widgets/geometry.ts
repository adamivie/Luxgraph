/**
 * SVG geometry for rotary controls (07 §7.3 knob: 270° arc from −135° to +135°,
 * 0° pointing up, clockwise positive).
 */

export const KNOB_START_DEG = -135;
export const KNOB_SWEEP_DEG = 270;

export function polar(cx: number, cy: number, r: number, deg: number): readonly [number, number] {
  const rad = (deg * Math.PI) / 180;
  return [cx + r * Math.sin(rad), cy - r * Math.cos(rad)];
}

const fmt = (n: number): string => (Math.round(n * 100) / 100).toString();

/** Clockwise arc path from `fromDeg` to `toDeg`; empty when the sweep is (near) zero. */
export function arcPath(cx: number, cy: number, r: number, fromDeg: number, toDeg: number): string {
  const [a, b] = fromDeg <= toDeg ? [fromDeg, toDeg] : [toDeg, fromDeg];
  if (b - a < 0.5) return '';
  const [x0, y0] = polar(cx, cy, r, a);
  const [x1, y1] = polar(cx, cy, r, b);
  const large = b - a > 180 ? 1 : 0;
  return `M ${fmt(x0)} ${fmt(y0)} A ${fmt(r)} ${fmt(r)} 0 ${String(large)} 1 ${fmt(x1)} ${fmt(y1)}`;
}

/** Angle of a normalised value on the knob sweep. */
export function knobAngle(norm: number): number {
  return KNOB_START_DEG + KNOB_SWEEP_DEG * Math.min(1, Math.max(0, norm));
}
