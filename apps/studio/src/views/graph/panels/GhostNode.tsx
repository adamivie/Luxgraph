/**
 * Ghost node preview (07 §8.2): while a palette row is active or dragged, a
 * translucent dashed card (`state.ghost` colour, ◌ glyph) of the node type is
 * drawn at the creation point in the canvas's world layer, with the wire it
 * would get (drop class + converter glyph preview). Uses the same
 * `nodeGeometry` as real cards so the ghost lands exactly where the node will.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { STATE_GLYPHS } from '@/design';
import { chainGlyph, type DropClass, type NodeDescriptor, type NodeDoc } from '@/model';

import { nodeGeometry } from '../canvas/nodeGeometry';
import { categoryLook } from './categoryLook';
import * as css from './graphPanels.css';

export interface GhostNodeProps {
  readonly descriptor: NodeDescriptor;
  /** World position. */
  readonly at: readonly [number, number];
  /** Wire preview from the palette's `fromPort`. */
  readonly wire: { readonly from: readonly [number, number]; readonly drop: DropClass } | null;
}

/** Horizontal bezier between two world points (the canvas wire shape). */
export function wirePath(a: readonly [number, number], b: readonly [number, number]): string {
  const dx = Math.max(40, Math.abs(b[0] - a[0]) * 0.5);
  const [x0, y0] = a;
  const [x1, y1] = b;
  const f = (n: number): string => String(Math.round(n * 10) / 10);
  return `M ${f(x0)} ${f(y0)} C ${f(x0 + dx)} ${f(y0)} ${f(x1 - dx)} ${f(y1)} ${f(x1)} ${f(y1)}`;
}

function dropText(drop: DropClass): string {
  switch (drop.kind) {
    case 'exact':
      return '=';
    case 'promote':
      return '↑';
    case 'auto':
      return chainGlyph(drop.chain);
    case 'explicit':
      return `+ ${drop.label}`;
    case 'none':
      return '✕';
  }
}

export function GhostNode({ descriptor, at, wire }: GhostNodeProps): ReactElement {
  const node: NodeDoc = {
    id: 'ghost',
    ty: descriptor.ty,
    label: null,
    params: {},
    bypass: false,
    onError: null,
    pos: [at[0], at[1]],
    subgraph: null,
  };
  const g = nodeGeometry(node, descriptor, [], 'full', false);
  const look = categoryLook(descriptor.category);
  // The wire attaches to the first input when the source is on the left, else to the first output.
  const fromLeft = wire !== null && wire.from[0] <= at[0];
  const anchor = fromLeft ? g.inputs[0] : g.outputs[0];
  const end: readonly [number, number] | null = anchor === undefined ? null : [at[0] + anchor.dx, at[1] + anchor.dy];

  return (
    <>
      {wire !== null && end !== null && (
        <svg className={css.ghostWire} width={1} height={1} aria-hidden="true">
          <path className={css.ghostWirePath} d={fromLeft ? wirePath(wire.from, end) : wirePath(end, wire.from)} />
          <text x={(wire.from[0] + end[0]) / 2} y={(wire.from[1] + end[1]) / 2 - 6} className={css.ghostWireLabel}>
            {dropText(wire.drop)}
          </text>
        </svg>
      )}
      <div
        className={css.ghostCard}
        style={{ left: at[0], top: at[1], width: g.w, height: g.h }}
        role="img"
        aria-label={`New ${descriptor.label} node preview`}
        data-ghost={descriptor.ty}
      >
        <div className={css.ghostHeader}>
          <span aria-hidden="true">{STATE_GLYPHS.ghost}</span>
          <span aria-hidden="true">{look.glyph}</span>
          <span>{descriptor.label}</span>
        </div>
      </div>
    </>
  );
}
