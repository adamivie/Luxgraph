/**
 * Edge mini-inspector (07 §8.4): opened from a converter glyph or an edge
 * selection; shows source → destination with resolved types, the converter
 * chain (glyph, label, node type) or the drop class, the latency badge, and
 * "Materialize" (replaces the auto conversion by explicit converter nodes:
 * `add_node` per chain step + `connect`s, one envelope). Disconnect button.
 * `EdgeConversionParams` editing waits for the engine's edge `conv` field
 * (not in M1, B2 doc §3.6).
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { Button } from '@/design';
import {
  AUTO_CONVERTERS,
  type AutoConverterName,
  classifyDrop,
  type DropClass,
  type EdgeDoc,
  type EntityId,
  type GraphDoc,
  type GraphTarget,
  type LocalEdit,
  newUlid,
  type NodeCatalogue,
  nodeJson,
  paramPortType,
  parsePortTypeSpec,
  type PortKeyDoc,
  type PortType,
  type PortTypeSpec,
  type ResolvedTypes,
} from '@/model';
import { useServices } from '@/shell';

import { useCatalogue, useGraphEditor, useGraphRead, useResolvedTypes } from '../graphContext';
import { sendEdits, useEditBlock } from '../panels/editAccess';
import * as css from '../panels/graphPanels.css';

export interface EdgeInspectorProps {
  readonly target: GraphTarget;
  readonly edge: EdgeDoc;
  readonly onClose: () => void;
}

/** The type of one edge end: resolved by the engine when known, else the declared spec. */
export function endType(
  graph: GraphDoc,
  catalogue: NodeCatalogue,
  types: ResolvedTypes | null,
  node: EntityId,
  port: PortKeyDoc,
): PortType | PortTypeSpec | null {
  const n = graph.nodes.get(node);
  const d = n === undefined ? undefined : catalogue.get(n.ty);
  if (d === undefined) return null;
  if (port.dir === 'param') {
    const p = d.params.find((x) => x.key === port.key);
    return p === undefined ? null : paramPortType(p.spec);
  }
  const resolved = types?.get(node, port.dir, port.key)?.type ?? null;
  if (resolved !== null) return resolved;
  const decl = (port.dir === 'out' ? d.outputs : d.inputs).find((x) => x.key === port.key);
  return decl === undefined ? null : parsePortTypeSpec(decl.type);
}

function typeText(t: PortType | PortTypeSpec | null): string {
  if (t === null) return 'unknown';
  if (typeof t === 'string') return t;
  switch (t.kind) {
    case 'exact':
      return t.type;
    case 'var':
      return `${t.class} (not resolved yet)`;
    case 'lifted':
      return `lifted ${t.elemClass} (not resolved yet)`;
  }
}

/**
 * Edits replacing the auto conversion of `edge` by explicit converter nodes
 * (one per chain step, laid out between the two ends). Null when a converter
 * type is unknown to the catalogue.
 */
export function materializeEdits(
  graph: GraphDoc,
  catalogue: NodeCatalogue,
  edge: EdgeDoc,
  chain: readonly AutoConverterName[],
  mint: () => EntityId = newUlid,
): readonly LocalEdit[] | null {
  const a = graph.nodes.get(edge.from.node)?.pos ?? [0, 0];
  const b = graph.nodes.get(edge.to.node)?.pos ?? [a[0] + 300, a[1]];
  const edits: LocalEdit[] = [{ kind: 'disconnect', edge: edge.id }];
  let prev: { node: EntityId; port: PortKeyDoc } = edge.from;
  for (const [i, name] of chain.entries()) {
    const ty = AUTO_CONVERTERS[name].nodeType;
    const d = catalogue.get(ty);
    const input = d?.inputs[0];
    const output = d?.outputs[0];
    if (input === undefined || output === undefined) return null;
    const id = mint();
    const t = (i + 1) / (chain.length + 1);
    edits.push(
      { kind: 'add_node', node: nodeJson({ id, ty, pos: [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t] }) },
      { kind: 'connect', edge: { id: mint(), from: prev, to: { node: id, port: { dir: 'in', key: input.key } } } },
    );
    prev = { node: id, port: { dir: 'out', key: output.key } };
  }
  edits.push({ kind: 'connect', edge: { id: mint(), from: prev, to: edge.to } });
  return edits;
}

function dropSummary(drop: DropClass | null): string {
  if (drop === null) return 'Types not known yet.';
  switch (drop.kind) {
    case 'exact':
      return 'Types match: no conversion.';
    case 'promote':
      return 'Promoted automatically (lossless).';
    case 'auto':
      return drop.promote ? 'Promoted, then converted automatically:' : 'Converted automatically:';
    case 'explicit':
      return `Needs an explicit ${drop.label} node.`;
    case 'none':
      return `${drop.code}: ${drop.message}`;
  }
}

export function EdgeInspector({ target, edge, onClose }: EdgeInspectorProps): ReactElement {
  const services = useServices();
  const graph = useGraphRead(target)?.graph ?? null;
  const catalogue = useCatalogue(target.root);
  const types = useResolvedTypes(target.root);
  const readOnly = useGraphEditor((s) => s.readOnlyReason);
  const blocked = useEditBlock(readOnly);
  if (graph === null) return <p className={css.summary}>The graph is no longer open.</p>;
  const t = target.chain.length === 0 ? types : null;
  const from = endType(graph, catalogue, t, edge.from.node, edge.from.port);
  const to = endType(graph, catalogue, t, edge.to.node, edge.to.port);
  const drop = from === null || to === null ? null : classifyDrop(from, to);
  const latency = t?.get(edge.to.node, 'in', edge.to.port.key)?.latency ?? 0;
  const name = (id: EntityId): string => {
    const n = graph.nodes.get(id);
    return n === undefined ? id : (n.label ?? catalogue.get(n.ty)?.label ?? n.ty);
  };
  const chain = drop?.kind === 'auto' ? drop.chain : [];

  return (
    <div className={css.edgePanel} role="dialog" aria-label="Wire">
      <div className={css.edgeEnds}>
        <span className={css.edgeEnd}>
          <span>{name(edge.from.node)}</span>
          <span className={css.inputType}>
            {edge.from.port.key} · {typeText(from)}
          </span>
        </span>
        <span aria-hidden="true">→</span>
        <span className={css.edgeEnd}>
          <span>{name(edge.to.node)}</span>
          <span className={css.inputType}>
            {edge.to.port.key} · {typeText(to)}
          </span>
        </span>
      </div>
      <p className={css.summary}>{dropSummary(drop)}</p>
      {chain.length > 0 && (
        <ol className={css.chainList}>
          {chain.map((c) => (
            <li key={c} className={css.chainItem}>
              <span aria-hidden="true">{AUTO_CONVERTERS[c].glyph}</span>
              <span>
                {AUTO_CONVERTERS[c].label} <span className={css.inputType}>{AUTO_CONVERTERS[c].nodeType}</span>
              </span>
            </li>
          ))}
        </ol>
      )}
      {latency > 0 && (
        <p className={css.summary}>
          Latency: {latency} frame{latency === 1 ? '' : 's'}
        </p>
      )}
      {blocked !== null && <p className={css.summary}>{blocked}</p>}
      <div className={css.actions}>
        {chain.length > 0 && (
          <Button
            size="compact"
            disabled={blocked !== null}
            onClick={() => {
              const edits = materializeEdits(graph, catalogue, edge, chain);
              if (edits === null) return;
              void sendEdits(services, target, edits, 'Materialize conversion').then((ok) => {
                if (ok) onClose();
              });
            }}
          >
            Materialize
          </Button>
        )}
        <Button
          size="compact"
          disabled={blocked !== null}
          onClick={() => {
            void sendEdits(services, target, [{ kind: 'disconnect', edge: edge.id }], 'Disconnect').then((ok) => {
              if (ok) onClose();
            });
          }}
        >
          Disconnect
        </Button>
        <Button size="compact" onClick={onClose}>
          Close
        </Button>
      </div>
    </div>
  );
}
