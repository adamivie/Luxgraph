/**
 * One node card (07 §8.1 `LuxNode`): a black-glass raised card (§7.2 recipe
 * without backdrop blur — the canvas behind is flat, so the card uses the
 * pre-composited glass fill and stays cheap at 500 nodes), category chip and
 * glow accent in the header, label, bypass/mute toggles, type-coloured port
 * handles with shapes (07 §8.3), wired param rows, the live thumbnail slot
 * (`NodeThumbnail`, panels) and the diagnostic badge (`NodeDiagnosticBadge`,
 * panels). Selected: accent ring + lift (§7.3 hover parallax off in low-FX).
 * Bypassed: dimmed body + bypass glyph; errors: red header glyph (never colour
 * alone, VD-10). `memo` with a comparator on ids + version counters (07 §8.1).
 *
 * Accessible name: "{label}, {category} node, {n} inputs, {m} outputs[, bypassed][, {k} errors]".
 *
 * Owner: canvas agent.
 */

import { memo, type ReactElement } from 'react';

import { GlowChip, tokens } from '@/design';
import {
  type DropClass,
  type GraphDiagnosticInfo,
  type NodeDescriptor,
  type NodeDoc,
  nodeDisplayName,
  parsePortTypeSpec,
  type PortKeyDoc,
  portLook,
  type PortType,
  type ResolvedTypes,
  specDefault,
} from '@/model';

import { type Lod } from '../graphEditorStore';
import { categoryLook, UNKNOWN_LOOK } from '../panels/categoryLook';
import { NodeDiagnosticBadge } from '../panels/NodeDiagnosticBadge';
import { NodeThumbnail } from '../thumbnails/NodeThumbnail';
import * as css from './canvas.css';
import { inlineVars } from './inlineVars';
import { type NodeGeometry, type PortAnchor } from './nodeGeometry';
import { PortHandle } from './PortHandle';
import { NodePerfBadge, samePerfBadge } from '../perf/PerfBadge';
import { type PerfBadgeModel } from '../perf/perfModel';

export interface NodeCardProps {
  readonly graphId: string;
  readonly node: NodeDoc;
  readonly descriptor: NodeDescriptor | undefined;
  readonly geometry: NodeGeometry;
  readonly types: ResolvedTypes | null;
  readonly diagnostics: readonly GraphDiagnosticInfo[];
  readonly lod: Lod;
  readonly selected: boolean;
  readonly primary: boolean;
  /** Pending create/remove ghost (07 §4.5). */
  readonly ghost: 'create' | 'remove' | null;
  readonly readOnly: boolean;
  /** Connected ports, as `portId` keys. */
  readonly connected: ReadonlySet<string>;
  /** Drop classes of this card's ports while a wire is dragged (null otherwise). */
  readonly drops: ReadonlyMap<string, DropClass> | null;
  /** Transient drag offset (world px). */
  readonly offsetX: number;
  readonly offsetY: number;
  /** Roving tab stop (the focused node of the canvas). */
  readonly tabStop: boolean;
  readonly pinned: boolean;
  /** The engine's reason the node's preview tap is refused (null: not busy; X7). */
  readonly busy: string | null;
  /** Perf overlay value (null: overlay off or no data; 07 §8.8 R9). */
  readonly perf: PerfBadgeModel | null;
  readonly onToggleBypass: (node: string, bypass: boolean) => void;
}

/** Key of a port in `connected` / `drops`. */
export function portId(port: PortKeyDoc): string {
  return `${port.dir}:${port.key}`;
}

/** The type a port shows: resolved when the engine reported it, else the declared spec's default. */
export function shownType(types: ResolvedTypes | null, node: string, anchor: PortAnchor): PortType | null {
  const dir = anchor.port.dir === 'out' ? 'out' : 'in';
  const resolved = types?.get(node, dir, anchor.port.key)?.type;
  if (resolved !== undefined && resolved !== null) return resolved;
  if (typeof anchor.spec === 'string' && anchor.port.dir === 'param') return anchor.spec as PortType;
  const spec = parsePortTypeSpec(anchor.spec);
  return spec === null ? null : specDefault(spec);
}

function errorsOf(diags: readonly GraphDiagnosticInfo[]): number {
  return diags.filter((d) => d.diagnostic.severity === 'Error').length;
}

function NodeCardImpl(props: NodeCardProps): ReactElement {
  const { node, descriptor, geometry: g, types, diagnostics, lod, selected, ghost, readOnly, connected, drops } = props;
  const look = descriptor === undefined ? UNKNOWN_LOOK : categoryLook(descriptor.category);
  const name = nodeDisplayName(node, descriptor?.label);
  const errors = errorsOf(diagnostics);
  const x = node.pos[0] + props.offsetX;
  const y = node.pos[1] + props.offsetY;
  const dragging = props.offsetX !== 0 || props.offsetY !== 0;
  const category = descriptor?.category ?? 'unknown type';
  const accessible = [
    `${name}, ${category} node`,
    `${String(g.inputs.length)} ${g.inputs.length === 1 ? 'input' : 'inputs'}`,
    `${String(g.outputs.length)} ${g.outputs.length === 1 ? 'output' : 'outputs'}`,
    selected ? 'selected' : null,
    node.bypass ? 'bypassed' : null,
    errors > 0 ? `${String(errors)} ${errors === 1 ? 'error' : 'errors'}` : null,
    ghost === 'create' ? 'pending' : ghost === 'remove' ? 'being removed' : null,
  ]
    .filter((p) => p !== null)
    .join(', ');

  const common = {
    'data-node': node.id,
    'data-selected': selected,
    'data-dragging': dragging,
    'data-ghost': ghost ?? undefined,
    role: 'group',
    'aria-roledescription': 'node',
    'aria-label': accessible,
    tabIndex: props.tabStop ? 0 : -1,
  } as const;

  if (g.dot) {
    const out = g.outputs[0];
    const t = out === undefined ? null : shownType(types, node.id, out);
    return (
      <div
        {...common}
        className={css.dot}
        style={inlineVars([[css.portVar, tokens.color.port[portLook(t).color]]], {
          transform: `translate(${String(x)}px, ${String(y)}px)`,
        })}
      />
    );
  }

  const ports = (anchors: readonly PortAnchor[]) =>
    anchors.map((a) => {
      const id = portId(a.port);
      return (
        <PortHandle
          key={id}
          nodeId={node.id}
          port={a.port}
          label={a.label}
          look={portLook(shownType(types, node.id, a))}
          connected={connected.has(id)}
          drop={drops?.get(id) ?? null}
          x={a.dx}
          y={a.dy}
          required={a.required}
          disabled={readOnly}
        />
      );
    });
  const rowStyle = (a: PortAnchor, h: number) => ({ top: a.dy - h / 2, height: h });
  const showLabels = lod === 'full' && g.h > 30;
  return (
    <div
      {...common}
      className={css.card}
      data-bypassed={node.bypass}
      data-collapsed={g.h <= 30}
      data-perf-heat={props.perf?.heat}
      data-perf-kernel={props.perf?.kernel ?? undefined}
      style={inlineVars([[css.accentVar, look.color]], {
        width: g.w,
        height: g.h,
        transform: `translate(${String(x)}px, ${String(y)}px)`,
      })}
    >
      <div className={css.cardHeader}>
        <GlowChip color={look.color} size={12} intensity={tokens.glow.level.idle} />
        <span className={css.chip} aria-hidden="true">
          {look.glyph}
        </span>
        <span className={css.title} title={descriptor === undefined ? node.ty : `${name} (${descriptor.label})`}>
          {name}
        </span>
        {node.subgraph !== null && (
          <span className={css.headerGlyph.subgraph} aria-hidden="true" title="Subgraph: double-click to enter">
            {node.subgraph.kind === 'inline' ? '⬡' : '⧉'}
          </span>
        )}
        {props.pinned && (
          <span className={css.headerGlyph.pinned} aria-hidden="true" title="Thumbnail pinned">
            ⚲
          </span>
        )}
        {props.busy !== null && (
          <span
            className={css.headerGlyph.busy}
            role="img"
            aria-label={`Preview busy: ${props.busy}`}
            title={`Preview busy: ${props.busy}`}
          >
            ◌
          </span>
        )}
        {errors > 0 && (
          <span className={css.headerGlyph.error} aria-hidden="true">
            ✕
          </span>
        )}
        {lod === 'full' && (
          <button
            type="button"
            className={css.cardButton}
            aria-pressed={node.bypass}
            aria-label={node.bypass ? `Enable ${name}` : `Bypass ${name}`}
            title={readOnly ? undefined : node.bypass ? 'Enable (B)' : 'Bypass (B)'}
            disabled={readOnly}
            tabIndex={-1}
            onPointerDown={(e) => {
              e.stopPropagation();
            }}
            onClick={(e) => {
              e.stopPropagation();
              props.onToggleBypass(node.id, !node.bypass);
            }}
          >
            ⏻
          </button>
        )}
      </div>
      {props.perf !== null && <NodePerfBadge node={node.id} model={props.perf} nodeLabel={name} />}
      {diagnostics.length > 0 && (
        <div className={css.badgeSlot}>
          <NodeDiagnosticBadge nodeLabel={name} diagnostics={diagnostics} />
        </div>
      )}
      {g.thumbnail !== null && (
        <div
          className={css.thumb}
          style={{ left: g.thumbnail.dx, top: g.thumbnail.dy, width: g.thumbnail.w, height: g.thumbnail.h }}
        >
          <NodeThumbnail node={node.id} label={name} w={g.thumbnail.w} h={g.thumbnail.h} kind={g.thumbnail.kind} />
        </div>
      )}
      {descriptor === undefined && g.h > 30 && (
        <div className={css.unknownNote} style={{ top: 32 }}>
          Unknown type {node.ty} (E0101)
        </div>
      )}
      {showLabels &&
        g.inputs.map((a) => (
          <div key={`li${a.port.key}`} className={`${css.row} ${css.rowIn}`} style={rowStyle(a, 22)} aria-hidden="true">
            <span className={css.rowLabel}>{a.label}</span>
            <span className={css.rowSuffix}>{portLook(shownType(types, node.id, a)).suffix}</span>
          </div>
        ))}
      {showLabels &&
        g.outputs.map((a) => (
          <div
            key={`lo${a.port.key}`}
            className={`${css.row} ${css.rowOut}`}
            style={rowStyle(a, 22)}
            aria-hidden="true"
          >
            <span className={css.rowSuffix}>{portLook(shownType(types, node.id, a)).suffix}</span>
            <span className={css.rowLabel}>{a.label}</span>
          </div>
        ))}
      {g.h > 30 &&
        g.params.map((a) => (
          <div
            key={`lp${a.port.key}`}
            className={`${css.row} ${css.rowParam}`}
            style={rowStyle(a, 22)}
            aria-hidden="true"
          >
            <span className={css.rowLabel}>{a.label}</span>
          </div>
        ))}
      {ports(g.inputs)}
      {ports(g.outputs)}
      {ports(g.params)}
    </div>
  );
}

function sameProps(a: NodeCardProps, b: NodeCardProps): boolean {
  return (
    a.node === b.node &&
    a.descriptor === b.descriptor &&
    a.geometry === b.geometry &&
    a.types === b.types &&
    a.diagnostics === b.diagnostics &&
    a.lod === b.lod &&
    a.selected === b.selected &&
    a.primary === b.primary &&
    a.ghost === b.ghost &&
    a.readOnly === b.readOnly &&
    a.connected === b.connected &&
    a.drops === b.drops &&
    a.offsetX === b.offsetX &&
    a.offsetY === b.offsetY &&
    a.tabStop === b.tabStop &&
    a.pinned === b.pinned &&
    a.busy === b.busy &&
    samePerfBadge(a.perf, b.perf) &&
    a.onToggleBypass === b.onToggleBypass &&
    a.graphId === b.graphId
  );
}

export const NodeCard = memo(NodeCardImpl, sameProps);
