/**
 * Starter sources for "New shader node" (07 §8.2 palette, 02 §10.1
 * flavours): one per M1 flavour, each documented inline, reflecting clean on
 * the real engine (pinned by `tests/real/shader-editor.spec.ts`) and showing
 * the directive grammar (params with range/label/unit, a texture input for
 * Image). No caps: ranges are UI defaults, values are unbounded.
 *
 * Owner: editor agent.
 */

/** The executable flavours (Compute reflects but is E0706 in M1, so it has no template). */
export type ShaderFlavour = 'field' | 'pixel' | 'image';

export interface ShaderTemplate {
  readonly flavour: ShaderFlavour;
  /** Palette label, e.g. "Field shader". */
  readonly label: string;
  /** One line for the template chooser. */
  readonly description: string;
  /** The WGSL source with `//! lux.*` directives. */
  readonly source: string;
}

/** The templates, in chooser order (Field, Pixel, Image). */
export function shaderTemplates(): readonly ShaderTemplate[] {
  throw new Error('owner: editor agent');
}

/** The template of a flavour. */
export function shaderTemplate(flavour: ShaderFlavour): ShaderTemplate {
  void flavour;
  throw new Error('owner: editor agent');
}
