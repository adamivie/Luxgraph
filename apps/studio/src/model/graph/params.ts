/**
 * Param values of graph nodes (02 §5.2, 07 §8.7): the widget each
 * `ParamSpec` kind (and unit) maps to, value narrowing, clamping (mirrors
 * L3 so a prediction equals the engine's result), formatting and the
 * structural flag. Every M1 `ParamSpec` kind has a widget; the switch over
 * kinds is exhaustive, so a new engine kind fails the typecheck until its
 * widget exists.
 *
 * No brightness or strobe caps: ranges come from the descriptor only and
 * nothing here narrows them.
 *
 * Owner: panels agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type ParamDescriptor, type ParamSpec } from '@/gen/nodes';

import { type Json } from '../json';

/** The inspector widget of a param (07 §8.7 table; unit-specialised for floats/vecs). */
export type ParamWidgetKind =
  | 'float' // Knob or slider row + ValueField with unit
  | 'angle' // float with unit Degrees: circular dial
  | 'rate' // float with unit Hz / Beats: ValueField + Hz/Beats display
  | 'int' // stepper ValueField
  | 'bool' // Toggle
  | 'enum-segmented' // ≤ 5 options
  | 'enum-select' // > 5 options
  | 'color' // ColorChip + popover picker (linear RGBW + alpha)
  | 'vec' // n ValueFields
  | 'vec-stage' // vec with unit StageMeters: fields + "pick on stage"
  | 'seed' // number + reroll
  | 'selection' // selection query field with live count (stage.selection.resolve)
  | 'text'; // text field, debounced 400 ms commit

/** The widget for a spec. */
export function widgetKind(_spec: ParamSpec): ParamWidgetKind {
  throw new Error('owner: panels agent');
}

/** True when changing the param recompiles (not modulatable: ⟳ badge, 07 §8.7). */
export function isStructural(_p: ParamDescriptor): boolean {
  throw new Error('owner: panels agent');
}

/** The effective value of a param: the node's stored value, else the descriptor default. */
export function effectiveValue(_p: ParamDescriptor, _stored: Json | undefined): Json {
  throw new Error('owner: panels agent');
}

/** Narrows and clamps an edited value to the spec (null when it cannot be represented). */
export function normalizeValue(_spec: ParamSpec, _value: unknown): Json | null {
  throw new Error('owner: panels agent');
}

/** Short text of a value with its unit ("0.42 Hz", "Sine", "#FF3B5C · α 1"). */
export function formatValue(_spec: ParamSpec, _value: Json): string {
  throw new Error('owner: panels agent');
}

/** True when `value` equals the default (stored values equal to the default are removed: `set_param` with `null`). */
export function isDefault(_spec: ParamSpec, _value: Json): boolean {
  throw new Error('owner: panels agent');
}
