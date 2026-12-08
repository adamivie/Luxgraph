/**
 * Transform maths for the stage editors: quaternions (`[x, y, z, w]`, as
 * `lux_model::Transform3` stores them), Euler degrees for the inspector
 * (intrinsic X→Y→Z), TRS → column-major mat4, and selection centroids.
 *
 * Owner: stage agent.
 */

import { type Quat, type Transform3, type Vec3 } from '@/model';

const DEG = Math.PI / 180;

export function quatMul(a: Quat, b: Quat): Quat {
  const [ax, ay, az, aw] = a;
  const [bx, by, bz, bw] = b;
  return [
    aw * bx + ax * bw + ay * bz - az * by,
    aw * by - ax * bz + ay * bw + az * bx,
    aw * bz + ax * by - ay * bx + az * bw,
    aw * bw - ax * bx - ay * by - az * bz,
  ];
}

export function quatNormalize(q: Quat): Quat {
  const l = Math.hypot(q[0], q[1], q[2], q[3]);
  return l < 1e-12 ? [0, 0, 0, 1] : [q[0] / l, q[1] / l, q[2] / l, q[3] / l];
}

export function quatFromAxisAngle(axis: Vec3, deg: number): Quat {
  const l = Math.hypot(axis[0], axis[1], axis[2]) || 1;
  const h = (deg * DEG) / 2;
  const s = Math.sin(h) / l;
  return [axis[0] * s, axis[1] * s, axis[2] * s, Math.cos(h)];
}

export function rotateVec(q: Quat, v: Vec3): Vec3 {
  const [x, y, z, w] = q;
  // v' = v + 2w(q×v) + 2q×(q×v)
  const tx = 2 * (y * v[2] - z * v[1]);
  const ty = 2 * (z * v[0] - x * v[2]);
  const tz = 2 * (x * v[1] - y * v[0]);
  return [v[0] + w * tx + (y * tz - z * ty), v[1] + w * ty + (z * tx - x * tz), v[2] + w * tz + (x * ty - y * tx)];
}

/** Euler degrees (intrinsic X, then Y, then Z) → quaternion. */
export function eulerToQuat(e: Vec3): Quat {
  const qx = quatFromAxisAngle([1, 0, 0], e[0]);
  const qy = quatFromAxisAngle([0, 1, 0], e[1]);
  const qz = quatFromAxisAngle([0, 0, 1], e[2]);
  return quatNormalize(quatMul(quatMul(qx, qy), qz));
}

/** Quaternion → Euler degrees (inverse of {@link eulerToQuat}), rounded to 1e-6. */
export function quatToEuler(q: Quat): Vec3 {
  const [x, y, z, w] = quatNormalize(q);
  // Rotation matrix of q (row-major elements used below).
  const m02 = 2 * (x * z + w * y);
  const m12 = 2 * (y * z - w * x);
  const m22 = 1 - 2 * (x * x + y * y);
  const m01 = 2 * (x * y - w * z);
  const m00 = 1 - 2 * (y * y + z * z);
  const m11 = 1 - 2 * (x * x + z * z);
  const ry = Math.asin(Math.max(-1, Math.min(1, m02)));
  let rx: number;
  let rz: number;
  if (Math.abs(m02) < 0.999999) {
    rx = Math.atan2(-m12, m22);
    rz = Math.atan2(-m01, m00);
  } else {
    rx = Math.atan2(2 * (y * z + w * x), m11);
    rz = 0;
  }
  const r = (v: number): number => Math.round((v / DEG) * 1e6) / 1e6 || 0;
  return [r(rx), r(ry), r(rz)];
}

/** TRS → column-major 4×4. */
export function trsMatrix(t: Transform3): Float32Array {
  const [x, y, z, w] = quatNormalize(t.rotation);
  const [sx, sy, sz] = t.scale;
  const m = new Float32Array(16);
  m[0] = (1 - 2 * (y * y + z * z)) * sx;
  m[1] = 2 * (x * y + w * z) * sx;
  m[2] = 2 * (x * z - w * y) * sx;
  m[4] = 2 * (x * y - w * z) * sy;
  m[5] = (1 - 2 * (x * x + z * z)) * sy;
  m[6] = 2 * (y * z + w * x) * sy;
  m[8] = 2 * (x * z + w * y) * sz;
  m[9] = 2 * (y * z - w * x) * sz;
  m[10] = (1 - 2 * (x * x + y * y)) * sz;
  m[12] = t.translation[0];
  m[13] = t.translation[1];
  m[14] = t.translation[2];
  m[15] = 1;
  return m;
}

export function centroid(ts: readonly Transform3[]): Vec3 {
  if (ts.length === 0) return [0, 0, 0];
  const s = ts.reduce<[number, number, number]>(
    (a, t) => [a[0] + t.translation[0], a[1] + t.translation[1], a[2] + t.translation[2]],
    [0, 0, 0],
  );
  return [s[0] / ts.length, s[1] / ts.length, s[2] / ts.length];
}

export const IDENTITY_TRANSFORM: Transform3 = { translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] };
