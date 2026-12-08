/**
 * Edge mini-inspector (07 §8.4): opened from a converter glyph or an edge
 * selection; shows source → destination with resolved types, the converter
 * chain (glyph, label, node type) or the drop class, the latency badge, and
 * "Materialize" (replaces the auto conversion by explicit converter nodes,
 * one undo entry: `materialize_converter` with the compiler's derived ids so
 * converter state survives (M1c-C1 X2), else `add_node` per chain step +
 * `connect`s). Disconnect button.
 * `EdgeConversionParams` editing waits for the engine's edge `conv` field
 * (not in M1, B2 doc §3.6).
 *
 * Owner: nodeeditor agent (M1c-C1; panels agent in B2).
 */

import { type ReactElement } from 'react';

import { Button } from '@/design';
import {
  AUTO_CONVERTERS,
  classifyDrop,
  type DropClass,
  type EdgeDoc,
  type EntityId,
  type GraphDoc,
  type GraphTarget,
  type NodeCatalogue,
  paramPortType,
  parsePortTypeSpec,
  type PortKeyDoc,
  type PortType,
  type PortTypeSpec,
  type ResolvedTypes,
} from '@/model';
import { useServices } from '@/shell';

import { useCatalogue, useGraphEditor, useGraphRead, useResolvedTypes } from '../graphContext';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { sendEdits, useEditBlock } from '../panels/editAccess';
import { materializeBlocked, sendMaterialize } from './materialize';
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
  const nativeMaterialize = useGraphFeature(GRAPH_FEATURES.materialize);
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
  const noMaterialize = chain.length > 0 ? materializeBlocked(nativeMaterialize, chain) : null;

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
      {noMaterialize !== null && <p className={css.summary}>{noMaterialize}</p>}
      <div className={css.actions}>
        {chain.length > 0 && (
          <Button
            size="compact"
            disabled={blocked !== null || noMaterialize !== null}
            {...(noMaterialize === null ? {} : { title: noMaterialize })}
            onClick={() => {
              void sendMaterialize(services, target, graph, catalogue, edge, chain).then((ok) => {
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
