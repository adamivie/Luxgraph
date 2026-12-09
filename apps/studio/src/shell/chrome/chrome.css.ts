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
 * Each width is the bar's content width below which the level before it no longer fits
 * (measured at 1440 → 760 px with a second client connected; there is some slack for longer
 * chip labels and more avatars).
 */
export const TOP_BAR_LEVELS = {
  values: 1400,
  modeMenu: 1340,
  compactTransport: 1000,
  ledOnly: 930,
  minimal: 810,
} as const;

const below = (px: number): string => `topbar (max-width: ${String(px)}px)`;

/** Visually hidden (still the accessible name): the part's text leaves the layout. */
const hiddenText = {
  position: 'absolute',
  width: '1px',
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
    gap: '8px',
    minWidth: 0,
    padding: '6px 10px',
    zIndex: vars.z.safety,
    containerType: 'inline-size',
    containerName: 'topbar',
  },
]);

/** The full mode tabs (level 2 swaps them for {@link modeMenu}). */
export const modeTabs = style({
  '@container': { [below(TOP_BAR_LEVELS.modeMenu)]: { display: 'none' } },
});

export const modeMenu = style({
  display: 'none',
  '@container': { [below(TOP_BAR_LEVELS.modeMenu)]: { display: 'inline-flex' } },
});

export const tap = style({
  '@container': { [below(TOP_BAR_LEVELS.minimal)]: { display: 'none' } },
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
  '@container': { [below(TOP_BAR_LEVELS.minimal)]: { maxWidth: '120px', flexShrink: 1 } },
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
  '@container': { [below(TOP_BAR_LEVELS.compactTransport)]: { display: 'none' } },
  minWidth: '56px',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.md,
  color: vars.color.text.primary,
  textAlign: 'center',
});

export const bpm = style({ width: '72px' });

export const safety = style({
  position: 'relative',
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  flexShrink: 0,
  zIndex: vars.z.safety,
});

// Level 1: chip values leave the layout (they stay in the tooltip and the accessible name).
globalStyle(`${cluster} [data-part="value"]`, {
  '@container': { [below(TOP_BAR_LEVELS.values)]: hiddenText },
});
// Level 4: the status chips and the Safe/Armed chip keep their LED and glyph.
globalStyle(`${cluster} [data-part="label"], ${safety} [data-part="label"]`, {
  '@container': { [below(TOP_BAR_LEVELS.ledOnly)]: hiddenText },
});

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
  '@container': { [below(TOP_BAR_LEVELS.compactTransport)]: { display: 'none' } },
});

export const presenceMore = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted, marginLeft: '4px' });

/** Level 3: the avatars become one count ("2 others"). */
export const presenceCount = style({
  display: 'none',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  whiteSpace: 'nowrap',
  '@container': { [below(TOP_BAR_LEVELS.compactTransport)]: { display: 'inline' } },
});
