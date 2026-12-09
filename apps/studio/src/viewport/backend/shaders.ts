/**
 * GLSL ES 3.00 sources of the WebGL2 backend (docs/dev/M1c-frontend.md §3.2).
 * Vertex pulling everywhere: the geometry, emitter, transform and colour
 * tables are textures addressed with `texelFetch` (2048-wide rows), so no
 * per-pixel vertex attributes exist and colour uploads are `texSubImage2D`.
 *
 * Owner: stage agent.
 */

/** Row width of every per-pixel table texture. */
export const TABLE_W = 2048;
export const TABLE_SHIFT = 11;
/** Row width (texels) of the per-emitter transform texture (4 texels per emitter). */
export const XFORM_W = 1024;

const HEADER = `#version 300 es
precision highp float;
precision highp int;
precision highp usampler2D;
precision highp sampler2D;
`;

const TABLES = `
uniform sampler2D u_pos;
uniform usampler2D u_emit;
uniform sampler2D u_xform;
uniform int u_hasXform;
uniform int u_len;
uniform mat4 u_viewProj;
uniform vec2 u_viewport;
uniform float u_proj11;
uniform int u_ortho;

ivec2 tc(int i) { return ivec2(i & ${String(TABLE_W - 1)}, i >> ${String(TABLE_SHIFT)}); }

uint emitterOf(int p) { return texelFetch(u_emit, tc(p), 0).r; }

/** World position of pixel p: its stage position under its emitter's transform, if any. */
vec3 worldPos(int p) {
  vec3 pos = texelFetch(u_pos, tc(p), 0).xyz;
  if (u_hasXform == 1) {
    int b = int(emitterOf(p)) * 4;
    mat4 m = mat4(
      texelFetch(u_xform, ivec2(b & ${String(XFORM_W - 1)}, b >> 10), 0),
      texelFetch(u_xform, ivec2((b + 1) & ${String(XFORM_W - 1)}, (b + 1) >> 10), 0),
      texelFetch(u_xform, ivec2((b + 2) & ${String(XFORM_W - 1)}, (b + 2) >> 10), 0),
      texelFetch(u_xform, ivec2((b + 3) & ${String(XFORM_W - 1)}, (b + 3) >> 10), 0));
    pos = (m * vec4(pos, 1.0)).xyz;
  }
  return pos;
}

/** Screen radius in pixels of a world radius at clip w. */
float pxRadius(float worldR, float w) {
  float k = u_ortho == 1 ? 1.0 : w;
  return worldR * u_proj11 * 0.5 * u_viewport.y / max(k, 1e-4);
}

vec3 hue(float h) {
  return clamp(vec3(abs(h * 6.0 - 3.0) - 1.0, 2.0 - abs(h * 6.0 - 2.0), 2.0 - abs(h * 6.0 - 4.0)), 0.0, 1.0);
}
`;

/** Bulb pass: instanced camera-facing quads, additive into the HDR target. */
export const BULB_VS = `${HEADER}${TABLES}
uniform sampler2D u_col;
uniform int u_first;
uniform int u_decimate;
uniform int u_step;
uniform int u_colCount;
uniform int u_white;
uniform int u_mode;
uniform float u_bulbM;
uniform float u_bulbScale;
uniform float u_exposure;
uniform vec3 u_unlit;
uniform int u_pick;
/** 1: one point sprite per bulb (drawArrays POINTS), else a 4-corner instanced quad. */
uniform int u_points;
/** Sprites: clip x/y scale of the guard-band viewport (bulbSprites.ts). */
uniform vec2 u_guard;
/** Diagnostics: 1 draws every bulb as a 1-pixel sprite (vertex work without fragments). */
uniform int u_probe;
/** 1: the bulb's world position is the a_pos attribute (static, no emitter transform). */
uniform int u_attrPos;
/**
 * Where the colour comes from: 0 the u_col table (texelFetch); 1 the a_c8 attribute (the
 * wire's rgbw8 bytes: a 4-byte stride, which Metal reads natively; ANGLE converts 2- and
 * 3-byte strides on every upload, so rgb565 and rgb8 stay in their native textures). sRGB
 * decodes through the tables below (exact for the 5-, 6- and 8-bit codes), not pow per vertex.
 */
uniform int u_colSrc;
/** Bits per channel of the table's sRGB codes: 5 (rgb565, green 6) or 8; 0: linear (rgb16f). */
uniform int u_colBits;
/** sRGB → linear of code i: u_lut8 for 8-bit, u_lut5 / u_lut6 for 565 (4 codes per vec4). */
uniform vec4 u_lut8[64];
uniform vec4 u_lut5[8];
uniform vec4 u_lut6[16];
/** Pixel size in world units of this draw (u_bulbM · ½ · bulbScale · √(decimate · step)). */
uniform float u_bulbR;
layout(location = 0) in vec2 a_corner;
layout(location = 1) in vec3 a_pos;
layout(location = 3) in uvec4 a_c8;
out vec3 v_col;
flat out int v_pixel;
/** The bulb's centre in framebuffer pixels and the half-size of its square (quad or sprite). */
flat out vec3 v_sprite;

float lut8(uint i) { return u_lut8[i >> 2u][i & 3u]; }
float lut5(uint i) { return u_lut5[i >> 2u][i & 3u]; }
float lut6(uint i) { return u_lut6[i >> 2u][i & 3u]; }

void main() {
  int k = (u_points == 1 ? gl_VertexID : gl_InstanceID) * u_step;
  int p = u_first + k * u_decimate;
  v_pixel = p;
  gl_PointSize = 1.0;
  v_sprite = vec3(0.0, 0.0, 1.0);
  if (p >= u_len) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); v_col = vec3(0.0); return; }
  vec3 pos = u_attrPos == 1 ? a_pos : worldPos(p);
  if (any(isnan(pos))) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); v_col = vec3(0.0); return; }
  vec4 clip = u_viewProj * vec4(pos, 1.0);
  vec3 col = vec3(0.0);
  if (k < u_colCount) {
    if (u_colSrc == 1) {
      col = vec3(lut8(a_c8.r), lut8(a_c8.g), lut8(a_c8.b));
      if (u_white == 1) col += vec3(float(a_c8.a) / 255.0);
    } else {
      vec4 c = texelFetch(u_col, tc(k), 0);
      // Normalized texels are code / (2^bits − 1) exactly: recover the code, then its table.
      if (u_colBits == 5) {
        uvec3 q = uvec3(round(c.rgb * vec3(31.0, 63.0, 31.0)));
        col = vec3(lut5(q.r), lut6(q.g), lut5(q.b));
      } else if (u_colBits == 8) {
        uvec3 q = uvec3(round(c.rgb * 255.0));
        col = vec3(lut8(q.r), lut8(q.g), lut8(q.b));
      } else {
        col = c.rgb;
      }
      if (u_white == 1) col += vec3(c.a);
    }
  }
  if (u_mode == 2) col = hue(fract(float(emitterOf(p)) * 0.618034)) * 0.8;
  col = col * u_exposure + u_unlit;
  float trueR = pxRadius(u_bulbR, clip.w);
  float r = max(trueR, 1.1);
  // Keep the energy of sub-pixel bulbs roughly constant when clamped up.
  col *= max(0.2, min(1.0, (trueR * trueR) / (r * r)) );
  float quad = u_pick == 1 ? r : r * 2.6;
  if (u_probe == 1) quad = 0.5;
  v_col = col;
  v_sprite = vec3((clip.xy / clip.w * 0.5 + 0.5) * u_viewport, quad);
  if (u_points == 1) {
    // The same square as the quad: centre at the projected bulb, side 2 × quad pixels.
    gl_PointSize = quad * 2.0;
    gl_Position = vec4(clip.xy * u_guard, clip.zw);
    return;
  }
  gl_Position = clip + vec4(a_corner * quad * 2.0 / u_viewport * (u_ortho == 1 ? 1.0 : clip.w), 0.0, 0.0);
}
`;

export const BULB_FS = `${HEADER}
in vec3 v_col;
flat in int v_pixel;
flat in vec3 v_sprite;
uniform int u_pick;
out vec4 o;
void main() {
  // UV of the fragment centre in the bulb's square, from its projected centre: the same for a
  // quad and a sprite (bit for bit), free of the quad's UV interpolation rounding and of
  // gl_PointCoord's driver-dependent precision.
  vec2 uv = (gl_FragCoord.xy - v_sprite.xy) / v_sprite.z;
  float r = length(uv);
  if (u_pick == 1) {
    if (r > 1.0) discard;
    uint id = uint(v_pixel + 1);
    o = vec4(float(id & 255u), float((id >> 8) & 255u), float((id >> 16) & 255u), float((id >> 24) & 255u)) / 255.0;
    return;
  }
  if (r > 1.0) discard;
  // Quad radius = 2.6 × bulb radius: hot core inside 1/2.6, soft halo outside.
  float core = 1.0 - smoothstep(0.25, 0.4, r);
  float halo = exp(-r * r * 7.0) * 0.45;
  o = vec4(v_col * (core + halo), 1.0);
}
`;

/** Overlay rings (selection, hover, walk, health) over pixel ranges, display space. */
export const RING_VS = `${HEADER}${TABLES}
uniform int u_first;
uniform int u_step;
uniform int u_end;
uniform float u_bulbM;
uniform float u_bulbScale;
uniform float u_minPx;
layout(location = 0) in vec2 a_corner;
out vec2 v_uv;
void main() {
  int p = u_first + gl_InstanceID * u_step;
  v_uv = a_corner;
  if (p >= u_end || p >= u_len) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); return; }
  vec3 pos = worldPos(p);
  vec4 clip = u_viewProj * vec4(pos, 1.0);
  float r = max(pxRadius(u_bulbM * 0.5 * u_bulbScale * sqrt(float(u_step)), clip.w), u_minPx) + 2.0;
  gl_Position = clip + vec4(a_corner * r * 2.0 / u_viewport * (u_ortho == 1 ? 1.0 : clip.w), 0.0, 0.0);
}
`;

export const RING_FS = `${HEADER}
in vec2 v_uv;
uniform vec4 u_color;
uniform int u_filled;
out vec4 o;
void main() {
  float r = length(v_uv);
  if (r > 1.0) discard;
  float a = u_filled == 1 ? 1.0 - smoothstep(0.6, 1.0, r) : smoothstep(0.55, 0.75, r) * (1.0 - smoothstep(0.85, 1.0, r));
  o = vec4(u_color.rgb * u_color.a * a, u_color.a * a);
}
`;

/** Wiring polyline: a line strip through a pixel range in wire order. */
export const WIRE_VS = `${HEADER}${TABLES}
uniform int u_first;
uniform int u_step;
uniform int u_end;
uniform vec3 u_from;
uniform vec3 u_to;
out vec3 v_col;
void main() {
  int p = min(u_first + gl_VertexID * u_step, u_end - 1);
  vec3 pos = worldPos(p);
  float t = float(p - u_first) / max(1.0, float(u_end - 1 - u_first));
  v_col = mix(u_from, u_to, t);
  gl_Position = u_viewProj * vec4(pos, 1.0);
}
`;

export const WIRE_FS = `${HEADER}
in vec3 v_col;
out vec4 o;
void main() { o = vec4(v_col * 0.9, 0.9); }
`;

/** Floor grid: world-space lines, faded with distance; screen-blended over the image. */
export const GRID_VS = `${HEADER}
uniform mat4 u_viewProj;
uniform float u_floorY;
layout(location = 0) in vec3 a_pos;
out float v_major;
out float v_fade;
void main() {
  v_major = a_pos.z;
  vec3 p = vec3(a_pos.x, u_floorY, a_pos.y);
  v_fade = 1.0 - smoothstep(18.0, 40.0, length(p.xz));
  gl_Position = u_viewProj * vec4(p, 1.0);
}
`;

export const GRID_FS = `${HEADER}
in float v_major;
in float v_fade;
uniform vec4 u_minor;
uniform vec4 u_majorC;
out vec4 o;
void main() {
  vec4 c = v_major > 0.5 ? u_majorC : u_minor;
  float a = c.a * v_fade;
  o = vec4(c.rgb * a, a);
}
`;

/** Full-screen triangle. */
export const FULL_VS = `${HEADER}
out vec2 v_uv;
void main() {
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  v_uv = p;
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
`;

/** Bloom downsample (4 bilinear taps at half-texel offsets: a 16-texel box). */
export const DOWN_FS = `${HEADER}
in vec2 v_uv;
uniform sampler2D u_src;
uniform vec2 u_texel;
out vec4 o;
void main() {
  vec3 c = texture(u_src, v_uv + u_texel * vec2(-1.0, -1.0)).rgb
         + texture(u_src, v_uv + u_texel * vec2(1.0, -1.0)).rgb
         + texture(u_src, v_uv + u_texel * vec2(-1.0, 1.0)).rgb
         + texture(u_src, v_uv + u_texel * vec2(1.0, 1.0)).rgb;
  o = vec4(c * 0.25, 1.0);
}
`;

/** Bloom upsample (tent), additively blended onto the next larger level. */
export const UP_FS = `${HEADER}
in vec2 v_uv;
uniform sampler2D u_src;
uniform vec2 u_texel;
uniform float u_weight;
out vec4 o;
void main() {
  vec3 c = texture(u_src, v_uv).rgb * 4.0
         + (texture(u_src, v_uv + vec2(u_texel.x, 0.0)).rgb + texture(u_src, v_uv - vec2(u_texel.x, 0.0)).rgb
         + texture(u_src, v_uv + vec2(0.0, u_texel.y)).rgb + texture(u_src, v_uv - vec2(0.0, u_texel.y)).rgb) * 2.0
         + texture(u_src, v_uv + u_texel).rgb + texture(u_src, v_uv - u_texel).rgb
         + texture(u_src, v_uv + vec2(u_texel.x, -u_texel.y)).rgb + texture(u_src, v_uv + vec2(-u_texel.x, u_texel.y)).rgb;
  o = vec4(c / 16.0 * u_weight, 1.0);
}
`;

/** Composite: HDR + bloom → AgX (minimal fit) → sRGB, over the theme background. */
export const COMPOSITE_FS = `${HEADER}
in vec2 v_uv;
uniform sampler2D u_hdr;
uniform sampler2D u_bloom;
uniform int u_hasBloom;
uniform float u_bloomStrength;
uniform vec3 u_bg;
out vec4 o;

vec3 agxContrast(vec3 x) {
  vec3 x2 = x * x;
  vec3 x4 = x2 * x2;
  return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

vec3 agx(vec3 c) {
  const mat3 inset = mat3(0.842479062253094, 0.0423282422610123, 0.0423756549057051,
                          0.0784335999999992, 0.878468636469772, 0.0784336,
                          0.0792237451477643, 0.0791661274605434, 0.879142973793104);
  const mat3 outset = mat3(1.19687900512017, -0.0528968517574562, -0.0529716355144438,
                           -0.0980208811401368, 1.15190312990417, -0.0980434501171241,
                           -0.0990297440797205, -0.0989611768448433, 1.15107367264116);
  const float minEv = -12.47393;
  const float maxEv = 4.026069;
  c = inset * c;
  c = clamp(log2(max(c, 1e-10)), minEv, maxEv);
  c = (c - minEv) / (maxEv - minEv);
  c = agxContrast(c);
  c = outset * c;
  // AgX output is display-encoded (≈ 2.2); return linear for the sRGB encode below.
  return pow(max(c, 0.0), vec3(2.2));
}

vec3 toSrgb(vec3 c) { return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c)); }

void main() {
  vec3 hdr = texture(u_hdr, v_uv).rgb;
  if (u_hasBloom == 1) hdr += texture(u_bloom, v_uv).rgb * u_bloomStrength;
  // Black stays black: AgX lifts zero slightly, so subtract its floor.
  vec3 mapped = max(agx(hdr) - agx(vec3(0.0)), 0.0);
  vec3 bgLin = mix(u_bg / 12.92, pow((u_bg + 0.055) / 1.055, vec3(2.4)), step(0.04045, u_bg));
  o = vec4(toSrgb(clamp(bgLin + mapped, 0.0, 1.0)), 1.0);
}
`;

/** Copy with a 9-tap blur (the ¼-res glass copy). */
export const BLUR_FS = `${HEADER}
in vec2 v_uv;
uniform sampler2D u_src;
uniform vec2 u_texel;
out vec4 o;
void main() {
  vec3 c = vec3(0.0);
  for (int y = -1; y <= 1; y++)
    for (int x = -1; x <= 1; x++) c += texture(u_src, v_uv + vec2(float(x), float(y)) * u_texel * 1.5).rgb;
  o = vec4(c / 9.0, 1.0);
}
`;
