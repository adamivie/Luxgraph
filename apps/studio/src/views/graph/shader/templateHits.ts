/**
 * "New shader node" in the node palette (07 §8.2; docs/dev/M1c-B3.md §3.8):
 * the Field / Pixel / Image templates are palette hits next to the built-in
 * nodes (queries such as "shader", "wgsl", "field shader", "new"). Each
 * template is reflected once per connection (`shader.reflect`, memoized), so
 * its hit has a real descriptor: port signature, ghost preview and drop-class
 * wiring work exactly as for built-in nodes. Enter creates it in one envelope
 * (`add_shader_node` with a client ULID + `connect` when opened from a wire),
 * selects it and focuses its code editor.
 *
 * Owner: editor agent.
 */

import { type NodeDescriptor, type ShaderFlavour, type ShaderTemplate } from '@/model';

export interface ShaderTemplateHit {
  readonly template: ShaderTemplate;
  /** The reflected descriptor; null until the reflect answered (row shown without signature). */
  readonly descriptor: NodeDescriptor | null;
  readonly score: number;
}

/** Reflected descriptors of the templates (empty until answered; refreshed on reconnect). */
export function useShaderTemplateDescriptors(): ReadonlyMap<ShaderFlavour, NodeDescriptor> {
  throw new Error('owner: editor agent');
}

/** Template hits for a palette query, best first (empty query: all three, in flavour order). */
export function searchShaderTemplates(
  _query: string,
  _descriptors: ReadonlyMap<ShaderFlavour, NodeDescriptor>,
): readonly ShaderTemplateHit[] {
  throw new Error('owner: editor agent');
}
