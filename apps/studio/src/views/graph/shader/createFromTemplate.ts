/**
 * Sends the creation of a shader node from a palette template (docs/dev/
 * M1c-B3.md §3.8): the palette's creation edits with the template's
 * `add_node` replaced by `add_shader_node` (the engine computes the type
 * from the source), followed by the wiring edits, as one envelope (one undo
 * entry). Resolves false (already reported) on failure.
 */

import {
  addShaderNodeOp,
  editAt,
  type EntityId,
  graphCommandAt,
  type GraphTarget,
  type LocalEdit,
  readGraphAt,
  shaderTemplate,
} from '@/model';
import { reportFailure, type ShellServices } from '@/shell';

import { GRAPH_FEATURES, hasGraphFeature } from '../graphFeatures';
import { OFFLINE_REASON } from '../panels/editAccess';
import { templateFlavour } from './templateHits';

function posOf(node: unknown): readonly [number, number] {
  const pos = typeof node === 'object' && node !== null ? (node as Readonly<Record<string, unknown>>)['pos'] : null;
  if (Array.isArray(pos) && typeof pos[0] === 'number' && typeof pos[1] === 'number') return [pos[0], pos[1]];
  return [0, 0];
}

/** True when `ty` is a palette template (created with {@link sendTemplateCreation}). */
export function isTemplateType(ty: string): boolean {
  return templateFlavour(ty) !== null;
}

/**
 * Sends `edits` (from the palette's `creationEdits`, first edit = the
 * template's `add_node` of `node`) on a document graph `target`, or inside an
 * inline subgraph when the engine negotiated `graph.at.v1`.
 */
export async function sendTemplateCreation(
  services: ShellServices,
  target: GraphTarget,
  ty: string,
  node: EntityId,
  edits: readonly LocalEdit[],
): Promise<boolean> {
  const flavour = templateFlavour(ty);
  const first = edits[0];
  // Inside an inline subgraph the shader node needs `at` (M1c-C1 X1); older engines keep the generic add.
  const nativeAt = hasGraphFeature(services, GRAPH_FEATURES.at);
  if (flavour === null || first?.kind !== 'add_node' || (target.chain.length > 0 && !nativeAt)) return false;
  const template = shaderTemplate(flavour);
  const label = `Add ${template.label}`;
  const outer = readGraphAt(services.store.getState().doc.view, { root: target.root, chain: [] })?.graph ?? null;
  const sync = services.host.connection?.sync;
  if (sync === undefined || outer === null) {
    services.toasts.push({
      severity: 'warn',
      message: `${label}: ${sync === undefined ? OFFLINE_REASON : 'the graph no longer exists.'}`,
      key: 'graph:offline',
    });
    return false;
  }
  const commands = [
    graphCommandAt(addShaderNodeOp(target.root, node, template.source, posOf(first.node), null), target.chain),
    ...editAt(target, outer, edits.slice(1), { nativeAt }),
  ];
  try {
    await sync.submit({ commands, label });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return false;
  }
}
