/**
 * Diagnostics gutter (07 §8.1 `DiagnosticsGutter`, §21.4): errors and
 * warnings of the graph (`graph.diagnostics` + `diag`) with severity glyphs,
 * code and message; click = select + frame the target node/edge; each
 * quick-fix is a button that applies its command batch as one envelope.
 * Collapsible: open by itself while there are errors or warnings, collapsed
 * to its counts otherwise (a click pins either state). Open or collapsed, the gutter keeps one
 * width, so a new error never resizes the canvas under the user. Inside an inline
 * subgraph it lists the diagnostics under that subgraph (M1c-C1 X1), and
 * their quick-fixes apply when the engine negotiated `graph.at.v1`.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useId, useMemo, useState } from 'react';
import { useStore } from 'zustand';

import { Button } from '@/design';
import { type GraphDiagnosticInfo, type GraphTarget } from '@/model';
import { useServices } from '@/shell';

import { emitGraphEvent } from '../commands/graphActions';
import { graphStoreFor, type NodeDiagnostics } from '../graphContext';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { entityNames, nameEntities, SEVERITY_GLYPH, SEVERITY_LABEL } from './diagnosticLook';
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
  const graphsView = useStore(services.store, (s) => s.doc.view['graphs']);
  const mixerView = useStore(services.store, (s) => s.doc.view['mixer']);
  const names = useMemo(() => entityNames({ graphs: graphsView, mixer: mixerView }), [graphsView, mixerView]);
  // `null`: automatic — open while the graph has errors or warnings, collapsed when only
  // infos (or nothing) remain; a click pins the choice. Either way the gutter keeps its width.
  const [pinned, setPinned] = useState<boolean | null>(null);
  const listId = useId();
  const errors = diagnostics.all.filter((d) => d.diagnostic.severity === 'Error').length;
  const warnings = diagnostics.all.filter((d) => d.diagnostic.severity === 'Warning').length;
  const infos = diagnostics.all.length - errors - warnings;
  const open = pinned ?? errors + warnings > 0;
  // Fixes inside an inline subgraph are `at`-addressed commands, which need `graph.at.v1` (M1c-C1 X1).
  const nativeAt = useGraphFeature(GRAPH_FEATURES.at);
  const editable = target.chain.length === 0 || nativeAt;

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
            setPinned(!open);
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
        {infos > 0 && (
          <span className={css.severityGlyph.Info} aria-label={`${String(infos)} notes`}>
            {SEVERITY_GLYPH.Info} {infos}
          </span>
        )}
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
                    {nameEntities(d.diagnostic.message, names)}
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
                    {nameEntities(d.diagnostic.message, names)}
                  </button>
                )}
                {d.fixes.length > 0 && (
                  <span className={css.gutterFixes}>
                    {d.fixes.map((fix) => (
                      <Button
                        key={fix.label}
                        size="compact"
                        disabled={!editable}
                        title={
                          editable
                            ? undefined
                            : 'This engine applies quick fixes to document graphs only: exit the subgraph first.'
                        }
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
