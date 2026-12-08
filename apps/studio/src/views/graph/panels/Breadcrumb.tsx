/**
 * Breadcrumb bar (07 §8.1/§8.5): owner › graph › subgraph › …, e.g.
 * "Deck A › Clip “Plasma Rain” › Rain (subgraph)". Each crumb is a button
 * (exit to that depth); the root crumb opens the graph picker. Shows the
 * focused-instance chip ("preview instance", "2 voices", 07 §8.6) and the
 * read-only lock glyph for linked library graphs.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useState } from 'react';

import { GLYPHS, StatusChip } from '@/design';
import { type GraphTarget } from '@/model';
import { useServices } from '@/shell';

import { graphStoreFor } from '../graphContext';
import { GraphPicker } from './GraphPicker';
import * as css from './graphPanels.css';

export interface BreadcrumbProps {
  readonly target: GraphTarget;
  /** Display names per depth (root graph name, then subgraph node labels). */
  readonly names: readonly string[];
  readonly ownerLabel: string | null;
  readonly instanceChip: string | null;
  readonly readOnly: boolean;
}

export function Breadcrumb({ target, names, ownerLabel, instanceChip, readOnly }: BreadcrumbProps): ReactElement {
  const services = useServices();
  const [picking, setPicking] = useState(false);
  const depth = target.chain.length;

  return (
    <nav className={css.breadcrumb} aria-label="Graph path">
      {ownerLabel !== null && (
        <>
          <span className={css.ownerLabel}>{ownerLabel}</span>
          <span className={css.crumbSep} aria-hidden="true">
            ›
          </span>
        </>
      )}
      <ol className={css.crumbList}>
        {names.map((name, i) => {
          const current = i === depth;
          const label = i === 0 ? name : `${name} (subgraph)`;
          return (
            <li key={`${String(i)}:${name}`} className={css.crumbList}>
              {i > 0 && (
                <span className={css.crumbSep} aria-hidden="true">
                  ›
                </span>
              )}
              <button
                type="button"
                className={css.crumb}
                aria-current={current ? 'page' : undefined}
                title={i === 0 ? 'Choose another graph' : `Exit to ${name}`}
                aria-haspopup={i === 0 ? 'dialog' : undefined}
                onClick={() => {
                  if (i === 0 && current) setPicking(true);
                  else graphStoreFor(services).getState().exitTo(i);
                }}
              >
                {label}
              </button>
            </li>
          );
        })}
      </ol>
      {readOnly && (
        <span className={css.lockGlyph} role="img" aria-label="read-only" title="Read-only">
          {GLYPHS.locked}
        </span>
      )}
      {instanceChip !== null && <StatusChip label={instanceChip} state="info" />}
      {picking && (
        <GraphPicker
          onClose={() => {
            setPicking(false);
          }}
        />
      )}
    </nav>
  );
}
