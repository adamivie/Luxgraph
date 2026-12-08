/**
 * Client-side view of `//! lux.*` directives (02 §10.3, M1c-B1 §1.1) for the
 * editor: highlighting, completions and the outline. Authoritative
 * reflection is the engine's (`shader.reflect`); this parser never reports
 * errors of its own, it only tokenizes what it recognizes.
 *
 * Owner: editor agent.
 */

import { type SourceRange } from './spans';

/** Directive kinds of the M1 grammar. */
export type DirectiveKind = 'node' | 'param' | 'input' | 'output';

/** `lux.param` types. */
export const PARAM_TYPES = ['f32', 'i32', 'u32', 'bool', 'color', 'vec2', 'vec3', 'vec4', 'enum'] as const;
export type DirectiveParamType = (typeof PARAM_TYPES)[number];

/** `lux.param` attributes. */
export const PARAM_ATTRS = ['range', 'curve', 'label', 'unit', 'doc'] as const;

/** `lux.node` attributes. */
export const NODE_ATTRS = ['name', 'category', 'doc', 'loop_limit', 'loop_budget'] as const;

/** One recognized token of a directive line. */
export interface DirectiveToken {
  readonly range: SourceRange;
  readonly role: 'marker' | 'kind' | 'name' | 'type' | 'attr' | 'string' | 'number' | 'punct' | 'unknown';
}

/** One `//!` line. `kind` is null for an unknown kind (the engine reports W0703) or a legacy `@` directive. */
export interface DirectiveLine {
  readonly line: number;
  readonly kind: DirectiveKind | null;
  /** The declared name (`lux.param NAME`, `lux.input NAME`, `lux.output NAME`). */
  readonly name: string | null;
  readonly tokens: readonly DirectiveToken[];
}

/** Every directive line of `source`, in order. */
export function scanDirectives(source: string): readonly DirectiveLine[] {
  void source;
  throw new Error('owner: editor agent');
}
