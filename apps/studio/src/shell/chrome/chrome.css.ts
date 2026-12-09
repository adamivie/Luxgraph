import { globalStyle, style } from '@vanilla-extract/css';

import { glassPanel, vars, well } from '@/design';

/**
 * Narrow top bar (C1 verification §6.4): the bar is a size container and gives things up in
 * priority order as it narrows, so nothing is clipped and the safety cluster (Arm, Blackout,
 * Panic) always stays on screen:
 *
 * 1. status chip values ("1 ms", "40 Hz") move into the chip's tooltip;
 * 2. the mode tabs become one "mode" menu button;
 * 3. the beat readout goes (the tempo stays) and the presence avatars become a count;
 * 4. the status chips and the Safe/Armed chip keep their LED and glyph only (the label stays
 *    the accessible name and the tooltip);
 * 5. TAP goes (the T shortcut stays) and the project name truncates harder.
 *
 * The bar is measured, not given fixed breakpoints (its natural width depends on fonts, the
 * project name, chip values, presence and language): `useFitLevel` (TopBar.tsx) lists the
 * levels in effect in the bar's `data-collapse` attribute, the fewest that make it fit, and
 * each rule below keys off one entry.
 */
export const TOP_BAR_LEVELS = ['values', 'modeMenu', 'compactTransport', 'ledOnly', 'minimal'] as const;
export type TopBarLevel = (typeof TOP_BAR_LEVELS)[number];

/** Visually hidden (still the accessible name): the part's text leaves the layout. */
const hiddenText = {
  position: 'absolute',
  width: '1px',
  minWidth: 0,
  height: '1px',
  margin: '-1px',
  padding: 0,
  overflow: 'hidden',
  clipPath: 'inset(50%)',
  whiteSpace: 'nowrap',
  border: 0,
} as const;

export const topBar = style([
  glassPanel,
  {
    position: 'relative',
    display: 'flex',
    alignItems: 'center',
    gap: '6px',
    minWidth: 0,
    padding: '6px 10px',
    zIndex: vars.z.safety,
  },
]);

/**
 * Everything in the bar but the safety cluster: takes the width the cluster leaves and is the
 * row `useFitLevel` measures. What it holds (chip values, project name, presence) can never
 * move the cluster.
 */
export const topRow = style({
  display: 'flex',
  alignItems: 'center',
  // 6 px (was 8 with one flat row): the 1440 px bar keeps more than useFitLevel's 24 px
  // hysteresis slack, so a level taken transiently (fonts loading, a resize) is given back.
  gap: '6px',
  flex: '1 1 0',
  minWidth: 0,
});

/** Selector for an element inside the bar while `level` is in effect. */
const when = (level: TopBarLevel): string => `${topBar}[data-collapse~="${level}"] &`;
/** Selector prefix for global rules while `level` is in effect. */
const whenG = (level: TopBarLevel): string => `${topBar}[data-collapse~="${level}"]`;

/** The full mode tabs (level 2 swaps them for {@link modeMenu}). */
export const modeTabs = style({
  selectors: { [when('modeMenu')]: { display: 'none' } },
});

export const modeMenu = style({
  display: 'none',
  selectors: { [when('modeMenu')]: { display: 'inline-flex' } },
});

export const tap = style({
  selectors: { [when('minimal')]: { display: 'none' } },
});

export const brand = style({
  fontWeight: vars.type.ui.weight.strong,
  fontSize: vars.type.ui.size.md,
  color: vars.color.text.primary,
  letterSpacing: '0.02em',
  whiteSpace: 'nowrap',
  '@media': { '(max-width: 1600px)': { display: 'none' } },
});

export const projectButton = style({
  maxWidth: '220px',
  minWidth: 0,
  flexShrink: 0,
  selectors: { [when('minimal')]: { maxWidth: '120px', flexShrink: 1 } },
});

export const projectName = style({ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });

export const dirtyDot = style({ color: vars.color.state.warn, marginLeft: '4px' });

export const cluster = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  flexShrink: 0,
});

export const transport = style([
  well,
  {
    display: 'flex',
    alignItems: 'center',
    gap: '6px',
    padding: '3px 6px',
    flexShrink: 0,
  },
]);

export const beat = style({
  selectors: { [when('compactTransport')]: { display: 'none' } },
  minWidth: '56px',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.md,
  color: vars.color.text.primary,
  textAlign: 'center',
});

export const bpm = style({ width: '72px' });

/** Anchored to the bar's right edge, outside the flexible row (`topRow`), packed right. */
export const safety = style({
  position: 'relative',
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'flex-end',
  marginLeft: 'auto',
  gap: '6px',
  flexShrink: 0,
  zIndex: vars.z.safety,
});

// Level 1: chip values leave the layout (they stay in the tooltip and the accessible name).
globalStyle(`${whenG('values')} ${cluster} [data-part="value"]`, hiddenText);
// Level 4: the status chips and the Safe/Armed chip keep their LED and glyph.
globalStyle(
  `${whenG('ledOnly')} ${cluster} [data-part="label"], ${whenG('ledOnly')} ${safety} [data-part="label"]`,
  hiddenText,
);

/**
 * The Engine chip: its round-trip time sits in a fixed 5-character slot ("1 ms" … "99 ms",
 * then "99+ms"; mono, tabular digits, right-aligned), so a changing RTT never changes the
 * chip's width or the bar's fit level.
 */
export const rttChip = style({});
globalStyle(`${rttChip} [data-part="value"]`, { display: 'inline-block', width: '5ch', textAlign: 'right' });

export const spacer = style({ flex: '1 1 0', minWidth: 0 });

export const statusBar = style([
  glassPanel,
  {
    display: 'flex',
    alignItems: 'center',
    gap: '14px',
    minWidth: 0,
    padding: '3px 12px',
    fontSize: vars.type.ui.size.xs,
    color: vars.color.text.muted,
  },
]);

export const statusItem = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  whiteSpace: 'nowrap',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
});

export const statusLink = style({
  color: vars.color.text.secondary,
  textDecoration: 'none',
  selectors: { '&:hover': { color: vars.color.text.primary, textDecoration: 'underline' } },
});

export const banners = style({ display: 'grid', gap: '6px' });

/** Presence avatar stack (07 §6.3): overlapping initials, newest last. */
export const presence = style({ display: 'flex', alignItems: 'center', gap: '2px', marginRight: '8px', flexShrink: 0 });

export const presenceAvatars = style({
  display: 'contents',
  selectors: { [when('compactTransport')]: { display: 'none' } },
});

export const presenceMore = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted, marginLeft: '4px' });

/** Level 3: the avatars become one count ("2 others"). */
export const presenceCount = style({
  display: 'none',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  whiteSpace: 'nowrap',
  selectors: { [when('compactTransport')]: { display: 'inline' } },
});
