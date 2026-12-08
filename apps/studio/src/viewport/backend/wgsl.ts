/**
 * WGSL sources of the WebGPU backend; the same passes and maths as the GLSL
 * in `shaders.ts` (bulb shape, AgX fit, bloom kernels) so the two backends
 * agree to within rounding.
 *
 * Owner: stage agent.
 */

const TABLES = `
@group(0) @binding(1) var<storage, read> pos: array<f32>;
@group(0) @binding(2) var<storage, read> emit: array<u32>;
@group(0) @binding(3) var<storage, read> xform: array<mat4x4f>;

fn worldPos(p: u32, hasXform: u32) -> vec4f {
  var w = vec3f(pos[p * 3u], pos[p * 3u + 1u], pos[p * 3u + 2u]);
  let e = emit[p];
  if (hasXform == 1u) { w = (xform[e] * vec4f(w, 1.0)).xyz; }
  return vec4f(w, f32(e));
}

fn pxRadius(worldR: f32, w: f32, proj11: f32, vh: f32, ortho: u32) -> f32 {
  let k = select(w, 1.0, ortho == 1u);
  return worldR * proj11 * 0.5 * vh / max(k, 1e-4);
}

fn hue(h: f32) -> vec3f {
  return clamp(vec3f(abs(h * 6.0 - 3.0) - 1.0, 2.0 - abs(h * 6.0 - 2.0), 2.0 - abs(h * 6.0 - 4.0)), vec3f(0.0), vec3f(1.0));
}

fn corner(i: u32) -> vec2f {
  return vec2f(select(-1.0, 1.0, (i & 1u) == 1u), select(-1.0, 1.0, i >= 2u));
}

fn isNan3(v: vec3f) -> bool { return any(v != v); }
`;

export const WGSL_BULB = `
struct U {
  vp: mat4x4f, viewport: vec2f, proj11: f32, ortho: u32,
  len: u32, hasXform: u32, first: u32, d: u32,
  step: u32, cols: u32, format: u32, mode: u32,
  bulbM: f32, bulbScale: f32, exposure: f32, pick: u32,
  unlit: vec3f,
};
@group(0) @binding(0) var<uniform> u: U;
${TABLES}
@group(0) @binding(4) var<storage, read> cols: array<u32>;

fn byteAt(i: u32) -> f32 { return f32((cols[i >> 2u] >> ((i & 3u) * 8u)) & 255u) / 255.0; }
fn toLinear(c: vec3f) -> vec3f {
  return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c < vec3f(0.04045));
}

fn colour(k: u32) -> vec3f {
  switch (u.format) {
    case 1u: {
      let b = k * 2u;
      let v = u32(byteAt(b) * 255.0 + 0.5) | (u32(byteAt(b + 1u) * 255.0 + 0.5) << 8u);
      return toLinear(vec3f(f32((v >> 11u) & 31u) / 31.0, f32((v >> 5u) & 63u) / 63.0, f32(v & 31u) / 31.0));
    }
    case 2u: {
      let b = k * 4u;
      return toLinear(vec3f(byteAt(b), byteAt(b + 1u), byteAt(b + 2u))) + vec3f(byteAt(b + 3u));
    }
    case 3u: {
      var c: vec3f;
      for (var i = 0u; i < 3u; i++) {
        let h = k * 3u + i;
        let w = unpack2x16float(cols[h >> 1u]);
        c[i] = select(w.x, w.y, (h & 1u) == 1u);
      }
      return c;
    }
    default: {
      let b = k * 3u;
      return toLinear(vec3f(byteAt(b), byteAt(b + 1u), byteAt(b + 2u)));
    }
  }
}

struct V {
  @builtin(position) position: vec4f,
  @location(0) uv: vec2f,
  @location(1) col: vec3f,
  @location(2) @interpolate(flat) pixel: u32,
};

@vertex fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> V {
  var o: V;
  let k = ii * u.step;
  let p = u.first + k * u.d;
  let c = corner(vi);
  o.uv = c;
  o.pixel = p;
  if (p >= u.len) { o.position = vec4f(2.0, 2.0, 2.0, 1.0); return o; }
  let wp = worldPos(p, u.hasXform);
  if (isNan3(wp.xyz)) { o.position = vec4f(2.0, 2.0, 2.0, 1.0); return o; }
  let clip = u.vp * vec4f(wp.xyz, 1.0);
  var col = vec3f(0.0);
  if (k < u.cols) { col = colour(k); }
  if (u.mode == 2u) { col = hue(fract(wp.w * 0.618034)) * 0.8; }
  col = col * u.exposure + u.unlit;
  let trueR = pxRadius(u.bulbM * 0.5 * u.bulbScale * sqrt(f32(u.d * u.step)), clip.w, u.proj11, u.viewport.y, u.ortho);
  let r = max(trueR, 1.1);
  col *= max(0.2, min(1.0, (trueR * trueR) / (r * r)));
  let quad = select(r * 2.6, r, u.pick == 1u);
  o.col = col;
  let k2 = select(clip.w, 1.0, u.ortho == 1u);
  o.position = clip + vec4f(c * quad * 2.0 / u.viewport * k2, 0.0, 0.0);
  return o;
}

@fragment fn fs(i: V) -> @location(0) vec4f {
  let r = length(i.uv);
  if (r > 1.0) { discard; }
  let core = 1.0 - smoothstep(0.25, 0.4, r);
  let halo = exp(-r * r * 7.0) * 0.45;
  return vec4f(i.col * (core + halo), 1.0);
}

@fragment fn fs_pick(i: V) -> @location(0) u32 {
  if (length(i.uv) > 1.0) { discard; }
  return i.pixel + 1u;
}
`;

export const WGSL_RING = `
struct R {
  vp: mat4x4f, viewport: vec2f, proj11: f32, ortho: u32,
  len: u32, hasXform: u32, first: u32, end: u32,
  step: u32, filled: u32, bulbM: f32, bulbScale: f32,
  minPx: f32, p0: f32, p1: f32, p2: f32,
  color: vec4f, endColor: vec4f,
};
@group(0) @binding(0) var<uniform> u: R;
${TABLES}

struct V { @builtin(position) position: vec4f, @location(0) uv: vec2f };

@vertex fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> V {
  var o: V;
  let p = u.first + ii * u.step;
  let c = corner(vi);
  o.uv = c;
  if (p >= u.end || p >= u.len) { o.position = vec4f(2.0, 2.0, 2.0, 1.0); return o; }
  let wp = worldPos(p, u.hasXform);
  let clip = u.vp * vec4f(wp.xyz, 1.0);
  let r = max(pxRadius(u.bulbM * 0.5 * u.bulbScale * sqrt(f32(u.step)), clip.w, u.proj11, u.viewport.y, u.ortho), u.minPx) + 2.0;
  let k2 = select(clip.w, 1.0, u.ortho == 1u);
  o.position = clip + vec4f(c * r * 2.0 / u.viewport * k2, 0.0, 0.0);
  return o;
}

@fragment fn fs(i: V) -> @location(0) vec4f {
  let r = length(i.uv);
  if (r > 1.0) { discard; }
  var a = smoothstep(0.55, 0.75, r) * (1.0 - smoothstep(0.85, 1.0, r));
  if (u.filled == 1u) { a = 1.0 - smoothstep(0.6, 1.0, r); }
  return vec4f(u.color.rgb * u.color.a * a, u.color.a * a);
}

struct W { @builtin(position) position: vec4f, @location(0) col: vec3f };

@vertex fn vs_wire(@builtin(vertex_index) vi: u32) -> W {
  var o: W;
  let p = min(u.first + vi * u.step, u.end - 1u);
  let wp = worldPos(p, u.hasXform);
  let t = f32(p - u.first) / max(1.0, f32(u.end - 1u - u.first));
  o.col = mix(u.color.rgb, u.endColor.rgb, t);
  o.position = u.vp * vec4f(wp.xyz, 1.0);
  return o;
}

@fragment fn fs_wire(i: W) -> @location(0) vec4f { return vec4f(i.col * 0.9, 0.9); }
`;

export const WGSL_GRID = `
struct G {
  vp: mat4x4f, viewport: vec2f, proj11: f32, ortho: u32,
  len: u32, hasXform: u32, a: u32, b: u32,
  minor: vec4f, major: vec4f,
};
@group(0) @binding(0) var<uniform> u: G;
struct V { @builtin(position) position: vec4f, @location(0) major: f32, @location(1) fade: f32 };
@vertex fn vs(@location(0) a: vec3f) -> V {
  var o: V;
  let p = vec3f(a.x, 0.0, a.y);
  o.major = a.z;
  o.fade = 1.0 - smoothstep(18.0, 40.0, length(p.xz));
  o.position = u.vp * vec4f(p, 1.0);
  return o;
}
@fragment fn fs(i: V) -> @location(0) vec4f {
  let c = select(u.minor, u.major, i.major > 0.5);
  let a = c.a * i.fade;
  return vec4f(c.rgb * a, a);
}
`;

const FULLSCREEN = `
struct F { @builtin(position) position: vec4f, @location(0) uv: vec2f };
@vertex fn vs(@builtin(vertex_index) vi: u32) -> F {
  var o: F;
  let p = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
  o.uv = vec2f(p.x, 1.0 - p.y);
  o.position = vec4f(p * 2.0 - 1.0, 0.0, 1.0);
  return o;
}
`;

export const WGSL_BLOOM = `
struct B { texel: vec2f, weight: f32, pad: f32 };
@group(0) @binding(0) var<uniform> u: B;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
${FULLSCREEN}
@fragment fn fs_down(i: F) -> @location(0) vec4f {
  let t = u.texel;
  let c = textureSample(src, smp, i.uv + t * vec2f(-1.0, -1.0)).rgb + textureSample(src, smp, i.uv + t * vec2f(1.0, -1.0)).rgb
        + textureSample(src, smp, i.uv + t * vec2f(-1.0, 1.0)).rgb + textureSample(src, smp, i.uv + t * vec2f(1.0, 1.0)).rgb;
  return vec4f(c * 0.25, 1.0);
}
@fragment fn fs_up(i: F) -> @location(0) vec4f {
  let t = u.texel;
  let c = textureSample(src, smp, i.uv).rgb * 4.0
    + (textureSample(src, smp, i.uv + vec2f(t.x, 0.0)).rgb + textureSample(src, smp, i.uv - vec2f(t.x, 0.0)).rgb
    + textureSample(src, smp, i.uv + vec2f(0.0, t.y)).rgb + textureSample(src, smp, i.uv - vec2f(0.0, t.y)).rgb) * 2.0
    + textureSample(src, smp, i.uv + t).rgb + textureSample(src, smp, i.uv - t).rgb
    + textureSample(src, smp, i.uv + vec2f(t.x, -t.y)).rgb + textureSample(src, smp, i.uv + vec2f(-t.x, t.y)).rgb;
  return vec4f(c / 16.0 * u.weight, 1.0);
}
`;

export const WGSL_COMPOSITE = `
struct C { bg: vec3f, strength: f32, hasBloom: f32 };
@group(0) @binding(0) var<uniform> u: C;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var hdr: texture_2d<f32>;
@group(0) @binding(3) var bloom: texture_2d<f32>;
${FULLSCREEN}
fn agxContrast(x: vec3f) -> vec3f {
  let x2 = x * x;
  let x4 = x2 * x2;
  return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}
fn agx(c0: vec3f) -> vec3f {
  let inset = mat3x3f(0.842479062253094, 0.0423282422610123, 0.0423756549057051,
                      0.0784335999999992, 0.878468636469772, 0.0784336,
                      0.0792237451477643, 0.0791661274605434, 0.879142973793104);
  let outset = mat3x3f(1.19687900512017, -0.0528968517574562, -0.0529716355144438,
                       -0.0980208811401368, 1.15190312990417, -0.0980434501171241,
                       -0.0990297440797205, -0.0989611768448433, 1.15107367264116);
  let minEv = -12.47393;
  let maxEv = 4.026069;
  var c = inset * c0;
  c = clamp(log2(max(c, vec3f(1e-10))), vec3f(minEv), vec3f(maxEv));
  c = (c - minEv) / (maxEv - minEv);
  c = outset * agxContrast(c);
  return pow(max(c, vec3f(0.0)), vec3f(2.2));
}
fn toSrgb(c: vec3f) -> vec3f {
  return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c < vec3f(0.0031308));
}
@fragment fn fs(i: F) -> @location(0) vec4f {
  var h = textureSample(hdr, smp, i.uv).rgb;
  let b = textureSample(bloom, smp, i.uv).rgb;
  if (u.hasBloom > 0.5) { h += b * u.strength; }
  let mapped = max(agx(h) - agx(vec3f(0.0)), vec3f(0.0));
  let bgLin = select(pow((u.bg + 0.055) / 1.055, vec3f(2.4)), u.bg / 12.92, u.bg < vec3f(0.04045));
  return vec4f(toSrgb(clamp(bgLin + mapped, vec3f(0.0), vec3f(1.0))), 1.0);
}
`;
