/**
 * Design tokens — THE ONLY source of colours, elevation, glow, radius, blur,
 * motion and typography in the Studio (spine §16, 07 §7.1).
 *
 * Lint (`luxgraph/no-raw-color`, `luxgraph/no-raw-shadow`) fails CI on colour,
 * shadow and filter literals anywhere else. `tokens.css.ts` turns these into
 * CSS custom properties; `recipes.css.ts` composes the glass/bevel/well/glow/
 * press recipes from them. Changing a value is a design-review change and
 * updates the screenshot goldens in the same PR (07 §7.11).
 *
 * Values are the normative starting points of 07 §7.1, aligned with the
 * approved prototypes (docs/design/prototype/, helmet.txt) where those refine
 * them; each deviation from the 07 listing is commented at the value.
 */
export const tokens = {
  color: {
    base: { 0: '#07080B', 1: '#0A0C10', 2: '#0E1016' }, // canvas levels (app bg, main view, docks)
    well: {
      fill: '#040507',
      deep: '#020304', // top stop of the well gradient (prototype `well` / empty slot)
      edgeShade: 'rgba(0,0,0,0.70)',
      edgeLight: 'rgba(255,255,255,0.05)',
    }, // inset wells
    glass: {
      // fill alpha 0.62 → 0.66: WCAG AA for text.secondary/muted over the worst-case bloom (§27.5, VERIFY note of §7.1)
      fill: 'rgba(18,20,28,0.66)', // panel (elevation 1)
      fillRaised: 'rgba(30,33,44,0.72)', // cards/controls on a panel (elevation 2; no own backdrop blur)
      fillFloating: 'rgba(16,18,25,0.74)', // popovers, menus, sheets, modals (elevation 3)
      fillStrong: 'rgba(22,25,34,0.86)', // under text blocks / nested panels (no own blur)
      fillSunken: 'rgba(10,12,16,0.70)', // pill chips sitting on glass (status/port chips, prototype)
      lowFx: '#14161E', // low-FX solid equivalents (same perceived luminance, ΔE ≤ 6)
      lowFxRaised: '#1C1F29',
      lowFxFloating: '#171A22',
    },
    border: { faint: 'rgba(255,255,255,0.06)', normal: 'rgba(255,255,255,0.10)', hi: 'rgba(255,255,255,0.18)' },
    highlight: {
      top: 'rgba(255,255,255,0.10)', // 1 px inner top edge on panels (prototype `.glass`)
      topRaised: 'rgba(255,255,255,0.14)', // 1 px inner top edge on raised controls
      topFloating: 'rgba(255,255,255,0.12)', // 1 px inner top edge on popovers (§7.2)
      specular: 'rgba(255,255,255,0.24)', // specular hotspot on caps/pads (idle)
      specularHover: 'rgba(255,255,255,0.32)',
      specularPressed: 'rgba(255,255,255,0.12)',
      bevelShade: 'rgba(0,0,0,0.38)', // bottom bevel edge
      gripLight: 'rgba(255,255,255,0.18)', // fader cap grip line (light half)
      gripDark: 'rgba(0,0,0,0.50)', // fader cap grip line (dark half)
    },
    cap: { top: '#3E4352', mid: '#23262F', bottom: '#101217' }, // knob/fader cap body gradient stops (prototype `.knob-brush`)
    // muted #6E7486 → #8C92A4: ≥ 4.5:1 on every glass fill over base.* and the worst-case bloom (§27.5)
    text: { primary: '#E8EAF0', secondary: '#A3A8B8', muted: '#8C92A4', onAccent: '#0A0C10' },
    accent: { ui: '#5CB8FF', focus: '#7CC4FF' }, // UI chrome accent (fixed) and focus ring
    led: { off: '#2A2E3A' }, // unlit LED / beat lamp
    axis: { x: '#FF5D6C', y: '#3DDC97', z: '#5CB8FF' }, // vector axes (Vec3Field labels, gizmo handles; 07 §9.2)
    lift: '#FFFFFF', // glow chip cores mix toward this by coreLift × g (§7.3)
    state: {
      // semantic; each has an icon+shape too (§22.1)
      ok: '#3DDC97',
      warn: '#FFB547',
      error: '#FF5D6C',
      info: '#5CB8FF',
      live: '#FF8A3D',
      armed: '#FF3B5C',
      queued: '#7CF3FF',
      recording: '#FF2E4D',
      ghost: '#B48CFF',
    },
    stateCvd: {
      // "CVD-safe palette" swap (§22.1)
      ok: '#4DA3FF',
      warn: '#FFB000',
      error: '#FF6A00',
      info: '#9AC8FF',
      live: '#FFB000',
      armed: '#FF6A00',
      queued: '#7CF3FF',
      recording: '#FF6A00',
      ghost: '#C9B3FF',
    },
    port: {
      // §8.3, paired with shapes
      Frame: '#FFC94D',
      Texture: '#4DD6FF',
      Field: '#B48CFF',
      PixelSignal: '#FF7AD9',
      Scalar: '#9BE37A',
      Int: '#7FCB6A',
      Bool: '#5FB35A',
      Vec: '#4DE0C2',
      Color: '#FFFFFF',
      Trigger: '#FF6B4D',
      AudioFeatures: '#D4FF4D',
      Selection: '#6FA8FF',
      Geometry: '#8C96B0',
    },
    content: [
      // 24 luminous swatches offered for tracks/clips/props
      '#FF3B5C',
      '#FF6B4D',
      '#FF8A3D',
      '#FFB547',
      '#FFD84D',
      '#E6F55A',
      '#B5F04D',
      '#7CE36A',
      '#3DDC97',
      '#2EE6C5',
      '#2ED8F0',
      '#4DB8FF',
      '#5C8CFF',
      '#7A6BFF',
      '#9B5CFF',
      '#C05CFF',
      '#E85CF0',
      '#FF5CC8',
      '#FF5C96',
      '#FF8FA8',
      '#FFC2A0',
      '#E8EAF0',
      '#A3A8B8',
      '#8C96B0',
    ],
    safety: { blackout: '#000000', blackoutRing: '#FF3B5C', panic: '#FF2E4D', engagedFill: '#3A0A12' },
    syntax: {
      // WGSL code editor (07 §8.11, M1c-B3): ≥ 4.5:1 on the editor well and nested glass (contrast.ts)
      keyword: '#C99BFF',
      type: '#62D2FF',
      attribute: '#FFB86B',
      function: '#8FE3B8',
      builtin: '#7EDDD0',
      prelude: '#FF8FDA',
      number: '#FFD47A',
      string: '#B8EE82',
      comment: '#8A91A3',
      directive: '#5CB8FF',
      directiveMarker: '#9AA0B2',
      definition: '#F2F4F8',
      variable: '#E1E4EC',
      punctuation: '#AAB0C0',
      invalid: '#FF6B78',
      activeLine: 'rgba(255,255,255,0.035)',
      selection: 'rgba(92,184,255,0.28)',
      matchingBracket: 'rgba(92,184,255,0.22)',
      searchMatch: 'rgba(255,181,71,0.30)',
    },
  },
  elevation: {
    // ≥ 3 visible levels required; we use 5 + safety
    well: { level: -1, blur: 0, fill: 'well.fill', border: 'none', z: 0 },
    canvas: { level: 0, blur: 0, fill: 'base.*', border: 'faint', z: 0 },
    panel: { level: 1, blur: 18, fill: 'glass.fill', border: 'normal', z: 100 },
    raised: { level: 2, blur: 0, fill: 'glass.fillRaised', border: 'normal', z: 200 }, // inherits parent blur
    floating: { level: 3, blur: 28, fill: 'glass.fillFloating', border: 'hi', z: 1000 },
    toast: { z: 2000 }, // toasts stack above popovers
    safety: { z: 10_000 }, // top bar safety cluster: never covered by popovers or modals
  },
  shadow: {
    // recipes consume these; never written inline
    wellInset: 'inset 0 2px 4px rgba(0,0,0,0.70), inset 0 -1px 0 rgba(255,255,255,0.05)',
    wellHover: 'inset 0 2px 4px rgba(0,0,0,0.60), inset 0 0 0 1px rgba(255,255,255,0.08)',
    panel: '0 10px 30px rgba(0,0,0,0.50), 0 1px 2px rgba(0,0,0,0.50)', // prototype `.glass`
    raised: '0 4px 12px rgba(0,0,0,0.50), 0 1px 0 rgba(0,0,0,0.60)',
    raisedHover: '0 6px 16px rgba(0,0,0,0.55), 0 1px 0 rgba(0,0,0,0.60)',
    pressed: '0 1px 2px rgba(0,0,0,0.60)',
    pressedInset: 'inset 0 2px 3px rgba(0,0,0,0.50)',
    floating: '0 18px 48px rgba(0,0,0,0.60), 0 2px 6px rgba(0,0,0,0.50)',
    capDrop: '0 2px 4px rgba(0,0,0,0.60)',
    capHover: '0 3px 6px rgba(0,0,0,0.60)', // knob cap lifted on hover (§7.3)
    capRing: 'inset 0 1px 0 rgba(255,255,255,0.14), inset 0 -1px 0 rgba(0,0,0,0.60)', // knob cap bevel ring
    chipBevel: 'inset 0 1px 0 rgba(255,255,255,0.35), inset 0 -1px 0 rgba(0,0,0,0.35)', // colour chips (§7.3)
    hollowRing: 'inset 0 0 0 1px rgba(255,255,255,0.18)', // black content: hollow chip with a border.hi ring (§7.3)
    gripLine: '0 1px 0 rgba(0,0,0,0.50)', // dark half under a fader grip line
    edgePanel: 'inset 0 1px 0 rgba(255,255,255,0.10)', // = highlight.top as a shadow layer
    edgeRaised: 'inset 0 1px 0 rgba(255,255,255,0.14)', // = highlight.topRaised
    edgeFloating: 'inset 0 1px 0 rgba(255,255,255,0.12)', // = highlight.topFloating
    specularTop: 'inset 0 1px 0 rgba(255,255,255,0.24)', // = highlight.specular (pads, caps)
    specularTopHover: 'inset 0 1px 0 rgba(255,255,255,0.32)',
    specularTopPressed: 'inset 0 1px 0 rgba(255,255,255,0.12)',
    bevelBottom: 'inset 0 -2px 0 rgba(0,0,0,0.38)', // = highlight.bevelShade
    lowFxPanel: '0 8px 20px rgba(0,0,0,0.45)', // §7.6 single-layer equivalents
    lowFxFloating: '0 16px 40px rgba(0,0,0,0.60)',
  },
  glow: {
    level: { off: 0, idle: 0.15, active: 0.55, playing: 0.85, alert: 1.0 },
    radiusPx: { sm: 6, md: 12, lg: 22 },
    layerAlpha: { sm: 0.9, md: 0.55, lg: 0.25 }, // per-layer alpha multiplied by intensity g (§7.4 recipe)
    lowFx: { radiusPx: 8, alpha: 0.7 }, // §7.6: one layer `0 0 8px rgba(c, 0.7·g)`
    coreLift: 0.15, // chip core mixes toward white by coreLift × g
    minCoreL: 0.28, // OKLCh L floor for chip cores so dark content stays visible
    hollowMaxL: 0.1, // content darker than this (OKLCh L) renders as a hollow chip with a border.hi ring
    hdr: { boostMax: 0.15, overflowCap: 3 }, // §7.4: overflow max(c) − 1 (≤ 3) adds up to +0.15 to g
    pulse: {
      armed: { shape: 'sine', hz: 1.0, min: 0.55, max: 1.0 },
      queued: { shape: 'square', grid: 'quantize', duty: 0.5, min: 0.2, max: 0.9 }, // phase-locked to beatNow()
      bta: { shape: 'sine', periodMs: 1200, min: 0.2, max: 0.8 },
      recording: { shape: 'sine', hz: 0.5, min: 0.6, max: 1.0 },
      activity: { holdMs: 300, decayMs: 160 }, // port/wire activity flash
    },
  },
  radius: { xs: 3, sm: 5, md: 8, lg: 12, xl: 16, pad: 10, pill: 999 }, // panels lg, floating xl, pads `pad`
  blur: { panel: 18, popover: 28, viewportCopyScale: 0.25, lowFx: 0, saturate: { panel: 1.4, popover: 1.6 } },
  viewportCopy: { sigmaPx: 6, maxHz: 30 }, // pre-blurred viewport copy: σ at ¼ res, ≤ 30 Hz (§7.2)
  bevel: {
    // gradient overlays for physical controls
    convex: 'linear-gradient(180deg, rgba(255,255,255,0.10) 0%, rgba(255,255,255,0.02) 40%, rgba(0,0,0,0.22) 100%)',
    concave: 'linear-gradient(180deg, rgba(0,0,0,0.25) 0%, rgba(0,0,0,0.05) 50%, rgba(255,255,255,0.04) 100%)',
    capRadial: 'radial-gradient(circle at 35% 30%, #3E4352 0%, #23262F 55%, #101217 100%)',
  },
  texture: {
    // surface textures from the approved prototypes (docs/design/prototype/helmet.txt)
    glassSheen: 'linear-gradient(180deg, rgba(255,255,255,0.05) 0%, rgba(255,255,255,0) 36%, rgba(0,0,0,0.10) 100%)',
    glassEdge:
      'linear-gradient(170deg, rgba(255,255,255,0.26), rgba(255,255,255,0.06) 30%, rgba(255,255,255,0.03) 70%, rgba(255,255,255,0.10))',
    floatingEdge:
      'linear-gradient(170deg, rgba(255,255,255,0.34), rgba(255,255,255,0.12) 30%, rgba(255,255,255,0.08) 70%, rgba(255,255,255,0.16))',
    headerSheen: 'linear-gradient(180deg, rgba(255,255,255,0.03), rgba(255,255,255,0) 32px)',
    sheen: 'linear-gradient(125deg, rgba(255,255,255,0.12) 0%, rgba(255,255,255,0.02) 34%, rgba(255,255,255,0) 60%)',
    vignette: 'radial-gradient(ellipse 85% 75% at 50% 40%, rgba(0,0,0,0) 55%, rgba(0,0,0,0.55))',
    wellFill: 'linear-gradient(180deg, #020304, #0A0C10)',
    capBar:
      'linear-gradient(180deg, rgba(255,255,255,0.16), rgba(255,255,255,0.02) 45%, rgba(0,0,0,0.25)), repeating-linear-gradient(90deg, rgba(255,255,255,0.05) 0 1px, rgba(255,255,255,0) 1px 2px), linear-gradient(180deg, #3E4352, #101217)',
    knobBrush:
      'repeating-conic-gradient(from 0deg, rgba(255,255,255,0.05) 0deg 1.5deg, rgba(0,0,0,0.06) 1.5deg 3deg), radial-gradient(circle at 35% 30%, #3E4352 0%, #23262F 55%, #101217 100%)',
    knobSpec:
      'radial-gradient(ellipse 58% 38% at 40% 22%, rgba(255,255,255,0.30), rgba(255,255,255,0) 70%), radial-gradient(circle at 50% 50%, rgba(0,0,0,0) 62%, rgba(0,0,0,0.35) 100%)',
    knobSpecHover:
      'radial-gradient(ellipse 58% 38% at 40% 22%, rgba(255,255,255,0.40), rgba(255,255,255,0) 70%), radial-gradient(circle at 50% 50%, rgba(0,0,0,0) 62%, rgba(0,0,0,0.35) 100%)',
    knobSpecPressed:
      'radial-gradient(ellipse 58% 38% at 40% 22%, rgba(255,255,255,0.15), rgba(255,255,255,0) 70%), radial-gradient(circle at 50% 50%, rgba(0,0,0,0) 62%, rgba(0,0,0,0.40) 100%)',
    hatch: 'repeating-linear-gradient(135deg, rgba(255,255,255,0.07) 0 2px, rgba(255,255,255,0) 2px 6px)', // stale data (§7.4)
    queuedStripes: 'repeating-linear-gradient(135deg, rgba(124,243,255,0.30) 0 3px, rgba(124,243,255,0) 3px 8px)', // reduced motion (§7.5)
    maskSolid: 'linear-gradient(#000 0 0)', // mask layer for gradient borders
    // edge fades of a scroller with more content past that edge (C1 mixer overflow affordance)
    maskFadeStart: 'linear-gradient(90deg, rgba(0,0,0,0.08) 0, #000 44px)',
    maskFadeEnd: 'linear-gradient(270deg, rgba(0,0,0,0.08) 0, #000 44px)',
    maskFadeBoth:
      'linear-gradient(90deg, rgba(0,0,0,0.08) 0, #000 44px, #000 calc(100% - 44px), rgba(0,0,0,0.08) 100%)',
  },
  press: {
    sinkPx: { pad: 2, button: 1, knob: 1, fader: 1 },
    liftPx: 1,
    tiltMaxDeg: 2,
    perspectivePx: 600,
    faderScale: 0.98,
  },
  motion: {
    duration: { press: 120, fast: 120, base: 160, slow: 200, shake: 120 }, // spine: 120–200 ms
    easing: {
      standard: 'cubic-bezier(0.2, 0.8, 0.2, 1)',
      enter: 'cubic-bezier(0.0, 0.0, 0.2, 1)',
      exit: 'cubic-bezier(0.4, 0.0, 1, 1)',
      press: 'cubic-bezier(0.3, 0.0, 0.2, 1)', // sink: fast start, soft landing
      release: 'cubic-bezier(0.34, 1.30, 0.64, 1)', // spring-back with ≤ 1 px overshoot
      linear: 'linear', // hold-to-confirm ring (operator judges time)
    },
    glowDataDriven: 'none', // glow follows engine data per frame; it is never tweened by CSS
  },
  timing: {
    holdConfirmMs: 800, // hold-to-confirm ring (§7.3)
    tooltipDelayMs: 500,
    toastMs: { info: 4000, error: 8000 }, // §21.1
    toastMaxVisible: 3,
    meterPeakHoldMs: 1500, // §7.3 meter peak hairline
    meterPeakFallPerSec: 1.5, // after the hold, the peak falls by this fraction of full scale per second
  },
  interaction: {
    dragPxPerRange: 200, // vertical knob drag over the full range
    scrubPxPerStep: 4, // ValueField horizontal scrub
    fineFactor: 0.1, // Shift (fine modifier)
    coarseFactor: 10, // PageUp / PageDown
    wheelGestureIdleMs: 250, // wheel implicit gesture ends after this idle time (§27.1)
  },
  meter: { segmentPx: 3, gapPx: 1 },
  pad: {
    // clip pad tile (§7.3): fill = clip colour at OKLCh L (chroma kept, gamut-mapped)
    stoppedL: 0.35,
    // §7.3 says 0.55; 0.48 keeps text.primary ≥ 4.5:1 on every content colour (VD-10) — the glow carries "playing"
    playingL: 0.48,
    width: 88,
    height: 64, // prototype Perform grid (07 §7.3 lists 88×56)
    showSize: 64, // Show mode minimum (square)
  },
  type: {
    ui: {
      family: '"Inter Variable", "Inter var", system-ui, sans-serif', // bundled (@fontsource-variable/inter)
      size: { xs: 11, sm: 12, md: 13, lg: 15, xl: 20, display: 28 },
      weight: { normal: 450, medium: 500, strong: 600, heavy: 700 },
    },
    mono: {
      family: '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, monospace', // bundled
      size: { xs: 10, sm: 11, md: 12 },
      features: '"tnum" 1, "zero" 1',
    },
    show: { size: { md: 18, lg: 24, xl: 36 } }, // Show mode
  },
  focus: { ringPx: 2, offsetPx: 2, color: 'accent.focus' },
  touch: { minTarget: 44, showTarget: 64, buildTarget: 24 }, // px (CSS)
  noise: { opacity: 0.06, pageOpacity: 0.045, size: 128, blend: 'overlay', seed: 0x1d5ea5 }, // grain to avoid banding
  contrast: {
    // §27.5 / VD-10 policy, enforced by contrast.test.ts
    body: 4.5,
    large: 3,
    bloomAlpha: 0.35, // worst-case bloom behind glass that every text token must survive
    bloomAlphaPeak: 0.55, // brightest prototype bloom: primary and secondary text must survive it too
  },
} as const;

export type Tokens = typeof tokens;

/** A key of `tokens.color.state` (semantic UI states, each paired with a glyph, 07 §7.8). */
export type StateColor = keyof Tokens['color']['state'];

/** A key of `tokens.color.port` (node-editor port types, 07 §8.3). */
export type PortColor = keyof Tokens['color']['port'];

/** Elevation level names, lowest to highest (07 §7.1, VD-2). */
export const elevationOrder = ['well', 'canvas', 'panel', 'raised', 'floating'] as const;
export type ElevationLevel = (typeof elevationOrder)[number];
