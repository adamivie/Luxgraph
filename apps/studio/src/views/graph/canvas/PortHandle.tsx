/**
 * A port handle: shape + port colour from `portLook` (07 §8.3), a glow ring
 * when connected, drop-class highlight while a wire is dragged (solid ring /
 * ring + converter glyph / dashed ring / dimmed, 07 §8.4). A button with the
 * accessible name "{port} {direction}, {type}[, connected to {node}]"; Enter
 * starts a keyboard wire (B2 doc §8).
 *
 * Owner: canvas agent.
 */

import { memo, type ReactElement } from 'react';

import { vars } from '@/design';
import { chainGlyph, type DropClass, type PortKeyDoc, type PortLook, type PortShape } from '@/model';

import * as css from './canvas.css';
import { inlineVars } from './inlineVars';

export interface PortHandleProps {
  readonly nodeId: string;
  readonly port: PortKeyDoc;
  readonly label: string;
  readonly look: PortLook;
  readonly connected: boolean;
  /** Drop class while a compatible wire is dragged (null when not dragging). */
  readonly drop: DropClass | null;
  /** Anchor position inside the card (px at zoom 1). */
  readonly x: number;
  readonly y: number;
  /** Required input with nothing wired (red ring, E0204). */
  readonly required?: boolean;
  /** "connected to {node} {port}" for the accessible name. */
  readonly connectedTo?: string | null;
  readonly disabled?: boolean;
}

/** The glyph of a port shape in a 12 × 12 box (07 §8.3: shape carries the type, colour alone never does). */
export function PortGlyph({ shape }: { readonly shape: PortShape }): ReactElement {
  switch (shape) {
    case 'rounded-square':
      return <rect className="shape" x={1} y={1} width={10} height={10} rx={3} />;
    case 'square':
      return <rect className="shape" x={1.5} y={1.5} width={9} height={9} />;
    case 'circle-dot':
      return (
        <>
          <circle className="shape" cx={6} cy={6} r={5} />
          <circle className="mark" cx={6} cy={6} r={1.2} />
        </>
      );
    case 'circle-bar':
      return (
        <>
          <circle className="shape" cx={6} cy={6} r={5} />
          <path className="mark" d="M3.5 6h5" />
        </>
      );
    case 'circle-small':
      return <circle className="shape" cx={6} cy={6} r={3.5} />;
    case 'square-small':
      return <rect className="shape" x={2.5} y={2.5} width={7} height={7} />;
    case 'diamond-small':
      return <path className="shape" d="M6 2l4 4-4 4-4-4z" />;
    case 'circle-ticks':
      return (
        <>
          <circle className="shape" cx={6} cy={6} r={4.5} />
          <path className="mark" d="M6 0v2M6 10v2M0 6h2M10 6h2" />
        </>
      );
    case 'circle-ring':
      return (
        <>
          <circle className="shape" cx={6} cy={6} r={5} />
          <circle className="mark" cx={6} cy={6} r={2.5} />
        </>
      );
    case 'diamond':
      return <path className="shape" d="M6 0.5l5.5 5.5-5.5 5.5-5.5-5.5z" />;
    case 'wave':
      return (
        <>
          <circle className="shape" cx={6} cy={6} r={5} />
          <path className="mark" d="M2.5 6q1.75-2.5 3.5 0t3.5 0" />
        </>
      );
    case 'hexagon':
      return <path className="shape" d="M3 1h6l3 5-3 5H3L0 6z" />;
    case 'triangle':
      return <path className="shape" d="M1.5 1l9 5-9 5z" />;
  }
}

function dropText(drop: DropClass): string {
  switch (drop.kind) {
    case 'exact':
      return 'compatible';
    case 'promote':
      return 'compatible, promoted';
    case 'auto':
      return `converts ${chainGlyph(drop.chain)}`;
    case 'explicit':
      return `needs ${drop.label}`;
    case 'none':
      return `not compatible (${drop.code})`;
  }
}

function PortHandleImpl({
  nodeId,
  port,
  label,
  look,
  connected,
  drop,
  x,
  y,
  required = false,
  connectedTo = null,
  disabled = false,
}: PortHandleProps): ReactElement {
  const direction = port.dir === 'out' ? 'output' : port.dir === 'in' ? 'input' : 'parameter input';
  const name = [
    `${label} ${direction}, ${look.spoken}`,
    connectedTo === null ? null : `connected to ${connectedTo}`,
    required && !connected ? 'required, not connected' : null,
    drop === null ? null : dropText(drop),
  ]
    .filter((p) => p !== null)
    .join(', ');
  return (
    <button
      type="button"
      className={css.port}
      style={inlineVars([[css.portVar, vars.color.port[look.color]]], { left: x, top: y })}
      data-port={`${nodeId}|${port.dir}|${port.key}`}
      data-connected={connected}
      data-required={required && !connected}
      data-drop={drop?.kind}
      aria-label={name}
      aria-disabled={disabled || undefined}
      tabIndex={-1}
    >
      <svg className={css.portSvg} viewBox="0 0 12 12" aria-hidden="true">
        <PortGlyph shape={look.shape} />
      </svg>
      {drop?.kind === 'auto' && (
        <span className={css.dropGlyph} aria-hidden="true">
          {chainGlyph(drop.chain)}
        </span>
      )}
    </button>
  );
}

export const PortHandle = memo(PortHandleImpl);
