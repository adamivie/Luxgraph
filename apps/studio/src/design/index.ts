/**
 * `@/design` — the visual design system (07 §7): tokens, CSS variables,
 * recipes, glass/glow primitives and widgets. The only place colours, shadows
 * and filters are defined (lint-enforced). May depend on `@/router` only (for
 * links on the `/design` page).
 * Owner: design-system agent (docs/dev/M1b-frontend.md).
 */
// Bundled fonts (07 §7.1: no network fonts; deterministic screenshots, offline venues).
import '@fontsource-variable/inter/wght.css';
import '@fontsource-variable/jetbrains-mono/wght.css';
import './global.css';

// Tokens, theme, recipes.
export { type ElevationLevel, elevationOrder, type PortColor, type StateColor, type Tokens, tokens } from './tokens';
export { type Theme, themeFromTokens } from './theme';
export { vars } from './tokens.css';
export {
  floatingSolid,
  focusRing,
  glassFloating,
  glassHeaderSheen,
  glassNested,
  glassPanel,
  glowChipShadow,
  glowColor,
  glowHost,
  glowShadow,
  grain,
  lowFx,
  raisedCard,
  raisedCardInteractive,
  reducedMotionQuery,
  reducedMotionSetting,
  vignette,
  visuallyHidden,
  selectChevron,
  well,
} from './recipes.css';
export { GLYPHS, STATE_GLYPHS, stateColor } from './glyphs';

// Colour math.
export {
  composite,
  contrastRatio,
  deltaE2000,
  linearToRgb,
  type Oklch,
  oklchToRgb,
  parseColor,
  type Rgb,
  type Rgba,
  rgbToLinear,
  rgbToOklch,
  toHex,
} from './color';

// Page-wide visual settings (low-FX, reduced motion, CVD palette).
export {
  type FxMode,
  FrameTimeMonitor,
  type FrameTimeMonitorOptions,
  getFxMode,
  getMotionSetting,
  getPalette,
  isReducedMotion,
  type MotionSetting,
  type Palette,
  setFxMode,
  setMotionSetting,
  setPalette,
  startAutoLowFx,
  supportsBackdropFilter,
  useFxMode,
  usePalette,
  useReducedMotion,
} from './fx';

// Glow (engine data → glow, 07 §7.4).
export {
  activityIntensity,
  GLOW_ATTRS,
  GLOW_PROPS,
  glowFromCss,
  glowFromLinear,
  type GlowState,
  playingIntensity,
  type PulseInput,
  pulseIntensity,
  type PulseKind,
  tonemap,
} from './glow/glow';
export {
  type FrameScheduler,
  GlowDriver,
  type GlowSample,
  type GlowSource,
  type GlowTarget,
  sharedGlowDriver,
} from './glow/GlowDriver';
export { type ChipShape, ColorChip, type ColorChipProps, GlowChip, type GlowChipProps } from './glow/GlowChip';
export { glowInlineStyle, useGlow } from './glow/useGlow';
export { type PulseOptions, usePulseGlow } from './glow/usePulse';

// Glass.
export { GlassPanel, type GlassPanelProps, RaisedCard, type RaisedCardProps } from './glass/GlassPanel';
export { GlassPopover, type GlassPopoverProps, type PopoverCloseReason } from './glass/GlassPopover';
export { type Align, placeFloating, type Placement, type Side } from './glass/position';
export { ViewportBackdrop } from './glass/ViewportBackdrop';
export {
  type ClientRect,
  copySigma,
  createCanvasViewportCopy,
  type ViewportCopyFrame,
  type ViewportCopySource,
} from './glass/viewportCopy';

// Widgets.
export {
  Button,
  type ButtonProps,
  type ButtonSize,
  HoldButton,
  type HoldButtonProps,
  Toggle,
  type ToggleProps,
} from './widgets/Button';
export { CLIP_GLYPHS, ClipSlot, type ClipSlotProps, type ClipSlotState } from './widgets/ClipSlot';
export {
  Avatar,
  type AvatarProps,
  type BadgeMenuHandlers,
  clientColor,
  HolderChip,
  type HolderChipProps,
  LiveBadge,
  type LiveBadgeProps,
  nameInitial,
} from './widgets/ControlBadges';
export { Fader, type FaderProps } from './widgets/Fader';
export { Knob, type KnobProps } from './widgets/Knob';
export { Meter, type MeterProps, type MeterSource } from './widgets/Meter';
export { type MeterReading, PeakHold } from './widgets/meterMath';
export { StatusChip, type StatusChipProps } from './widgets/StatusChip';
export { StatusBanner, type StatusBannerProps, type StatusBannerTone } from './widgets/StatusBanner';
export { type TabItem, Tabs, type TabsProps } from './widgets/Tabs';
export {
  Banner,
  type BannerProps,
  ToastRegion,
  type ToastRegionProps,
  ToastView,
  type ToastViewProps,
} from './widgets/Toast';
export {
  createToastQueue,
  type Severity,
  type Toast,
  type ToastAction,
  type ToastInput,
  type ToastQueue,
} from './widgets/toastQueue';
export { Tooltip, type TooltipProps } from './widgets/Tooltip';
export { type DemoState } from './widgets/types';
export { ValueField, type ValueFieldProps } from './widgets/ValueField';

// M1c widgets (docs/dev/M1c-frontend.md §2.4).
export {
  InspectorSection,
  type InspectorSectionProps,
  PropertyRow,
  type PropertyRowProps,
  PropertyWide,
} from './widgets/InspectorSection';
export { createPerfMonitor, type PerfMonitor, type PerfMonitorOptions } from './perfMonitor';
export { PerfHud, type PerfHudProps, type PerfSample } from './widgets/PerfHud';
export { SegmentedControl, type SegmentedControlProps, type SegmentedOption } from './widgets/SegmentedControl';
export { Select, type SelectOption, type SelectProps } from './widgets/Select';
export { Slider, type SliderProps } from './widgets/Slider';
export { SwatchPicker, type SwatchPickerProps } from './widgets/SwatchPicker';
export { TAG_PATTERN, tagError, TagInput, type TagInputProps } from './widgets/TagInput';
export { Toolbar, type ToolbarProps, ToolButton, type ToolButtonProps, ToolSeparator } from './widgets/ToolButton';
export { type TreeItem, TreeList, type TreeListProps } from './widgets/TreeList';
export { Vec3Field, type Vec3FieldProps } from './widgets/Vec3Field';
// M1c-B2 node editor widgets (panels agent; 07 §8.7 angle and colour params).
export { AngleDial, angleDelta, type AngleDialProps, pointerAngle } from './widgets/AngleDial';
export {
  ColorWheel,
  type ColorWheelProps,
  fromWheel,
  type Rgbw,
  toWheel,
  WHEEL_MAX_CHROMA,
} from './widgets/ColorWheel';
