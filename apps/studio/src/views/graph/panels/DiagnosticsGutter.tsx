/**
 * Diagnostics gutter (07 §8.1 `DiagnosticsGutter`, §21.4): errors and
 * warnings of the graph (`graph.diagnostics` + `diag`) with severity glyphs,
 * code and message; click = select + frame the target node/edge; each
 * quick-fix is a button that applies its command batch as one envelope.
 * Collapsible; the count shows in the breadcrumb bar.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useId, useState } from 'react';

import { Button } from '@/design';
import { type GraphDiagnosticInfo, type GraphTarget } from '@/model';
import { useServices } from '@/shell';

import { emitGraphEvent } from '../commands/graphActions';
import { graphStoreFor, type NodeDiagnostics } from '../graphContext';
import { SEVERITY_GLYPH, SEVERITY_LABEL } from './diagnosticLook';
import * as css from './graphPanels.css';
import { applyQuickFix } from './QuickFixMenu';

export interface DiagnosticsGutterProps {
  readonly target: GraphTarget;
  readonly diagnostics: NodeDiagnostics;
}

/** What a diagnostic points at in this graph (node or edge id), from the indexed maps. */
function pointsAt(
  d: GraphDiagnosticInfo,
  diagnostics: NodeDiagnostics,
): { readonly kind: 'node' | 'edge'; readonly id: string } | null {
  for (const [id, list] of diagnostics.byNode) if (list.includes(d)) return { kind: 'node', id };
  for (const [id, list] of diagnostics.byEdge) if (list.includes(d)) return { kind: 'edge', id };
  return null;
}

export function DiagnosticsGutter({ target, diagnostics }: DiagnosticsGutterProps): ReactElement {
  const services = useServices();
  const [open, setOpen] = useState(true);
  const listId = useId();
  const errors = diagnostics.all.filter((d) => d.diagnostic.severity === 'Error').length;
  const warnings = diagnostics.all.filter((d) => d.diagnostic.severity === 'Warning').length;
  const editable = target.chain.length === 0;

  const reveal = (d: GraphDiagnosticInfo): void => {
    const at = pointsAt(d, diagnostics);
    if (at === null) return;
    const store = graphStoreFor(services);
    store
      .getState()
      .select(
        at.kind === 'node' ? { nodes: [at.id] } : { edges: [at.id] },
        'replace',
        at.kind === 'node' ? at.id : null,
      );
    emitGraphEvent(store, { t: 'frame', what: 'selection' });
  };

  return (
    <section className={css.gutter} data-open={open} aria-label="Graph diagnostics">
      <div className={css.gutterHeader}>
        <button
          type="button"
          className={css.crumb}
          aria-expanded={open}
          aria-controls={listId}
          onClick={() => {
            setOpen(!open);
          }}
        >
          {open ? '▾' : '▸'} Diagnostics
        </button>
        <span className={css.severityGlyph.Error} aria-label={`${String(errors)} errors`}>
          {SEVERITY_GLYPH.Error} {errors}
        </span>
        <span className={css.severityGlyph.Warning} aria-label={`${String(warnings)} warnings`}>
          {SEVERITY_GLYPH.Warning} {warnings}
        </span>
      </div>
      {open && (
        <ul id={listId} className={css.gutterList}>
          {diagnostics.all.length === 0 && <li className={css.summary}>No problems in this graph.</li>}
          {diagnostics.all.map((d, i) => {
            const sev = d.diagnostic.severity;
            const at = pointsAt(d, diagnostics);
            return (
              <li key={`${d.diagnostic.code}:${d.diagnostic.target ?? ''}:${String(i)}`} className={css.gutterItem}>
                <span className={css.severityGlyph[sev]} aria-label={SEVERITY_LABEL[sev]}>
                  {SEVERITY_GLYPH[sev]}
                </span>
                {at === null ? (
                  <span>
                    <span className={css.gutterCode}>{d.diagnostic.code}</span>
                    {d.diagnostic.message}
                  </span>
                ) : (
                  <button
                    type="button"
                    className={css.gutterTarget}
                    title={`Select and frame the ${at.kind}`}
                    onClick={() => {
                      reveal(d);
                    }}
                  >
                    <span className={css.gutterCode}>{d.diagnostic.code}</span>
                    {d.diagnostic.message}
                  </button>
                )}
                {d.fixes.length > 0 && (
                  <span className={css.gutterFixes}>
                    {d.fixes.map((fix) => (
                      <Button
                        key={fix.label}
                        size="compact"
                        disabled={!editable}
                        title={editable ? undefined : 'Quick fixes apply to document graphs: exit the subgraph first.'}
                        onClick={() => void applyQuickFix(services, fix)}
                      >
                        {fix.label}
                      </Button>
                    ))}
                  </span>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
