/**
 * One widget per `ParamWidgetKind` (07 §8.7), built from the part A design
 * widgets (`Knob`, `Slider`, `ValueField`, `Toggle`, `SegmentedControl`,
 * `Select`, `Vec3Field`, `ColorChip` + popover, `TagInput`-style text):
 *
 * | Kind | Widget |
 * |---|---|
 * | float | Knob (compact) + ValueField with unit; Shift = fine, Ctrl = coarse |
 * | angle | circular dial (Knob in 360° mode) + ValueField in degrees |
 * | rate | ValueField with Hz / beats display |
 * | int | stepper ValueField |
 * | bool | Toggle |
 * | enum-segmented / enum-select | SegmentedControl (≤ 5) / Select, ⟳ when structural |
 * | color | ColorChip + popover (OKLCh wheel, linear RGBW values, alpha) |
 * | vec / vec-stage | n ValueFields (+ "pick on stage" for StageMeters) |
 * | seed | ValueField + reroll button |
 * | selection | query field with live match count (`stage.selection.resolve`) |
 * | text | text field, debounced 400 ms commit |
 *
 * No widget clamps below the descriptor's range and none adds a brightness or
 * strobe limit (user decision, docs/dev/M1c-frontend.md).
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type Json, type ParamSpec, type ParamWidgetKind } from '@/model';

export interface ParamWidgetProps {
  readonly kind: ParamWidgetKind;
  readonly spec: ParamSpec;
  readonly label: string;
  readonly value: Json;
  readonly disabled: boolean;
  readonly onGestureStart: () => void;
  readonly onChange: (value: Json) => void;
  readonly onGestureEnd: (commit: boolean) => void;
  /** Discrete commit (toggles, selects, text). */
  readonly onCommit: (value: Json) => void;
}

/** The widget for `props.kind` (exhaustive over `ParamWidgetKind`). */
export function ParamWidget(_props: ParamWidgetProps): ReactElement {
  throw new Error('owner: panels agent');
}
