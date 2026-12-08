/**
 * Inline diagnostics on a node card (07 §21.4): a severity glyph chip in the
 * header (✕ error, ▲ warning; count when > 1) whose tooltip lists the
 * messages; Enter/click opens the quick-fix menu (`QuickFixMenu`). Faults
 * (`W0702`, quarantined) use the same chip with their own glyph. A
 * diagnostic with a source span (shader nodes, M1c B3) adds "Open shader
 * editor at error line N", which selects the node and reveals the span in
 * its code editor.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useRef, useState } from 'react';

import { Tooltip } from '@/design';
import { type GraphDiagnosticInfo } from '@/model';
import { useServices } from '@/shell';

import { nodeOfTarget, openShaderEditorAt } from '../shader/focusRequest';
import { FAULT_CODES, FAULT_GLYPH, SEVERITY_GLYPH, SEVERITY_LABEL, worstSeverity } from './diagnosticLook';
import * as css from './graphPanels.css';
import { QuickFixMenu } from './QuickFixMenu';

export interface NodeDiagnosticBadgeProps {
  readonly nodeLabel: string;
  readonly diagnostics: readonly GraphDiagnosticInfo[];
}

export function NodeDiagnosticBadge({ nodeLabel, diagnostics }: NodeDiagnosticBadgeProps): ReactElement | null {
  const services = useServices();
  const ref = useRef<HTMLButtonElement | null>(null);
  const [menu, setMenu] = useState<HTMLElement | null>(null);
  const worst = worstSeverity(diagnostics);
  if (worst === null) return null;
  const fault = diagnostics.some((d) => FAULT_CODES.has(d.diagnostic.code));
  const fixes = diagnostics.flatMap((d) => d.fixes);
  const spanned = diagnostics.find(
    (d) => d.diagnostic.span !== undefined && d.diagnostic.span !== null && nodeOfTarget(d.diagnostic.target) !== null,
  );
  const at = spanned === undefined ? null : nodeOfTarget(spanned.diagnostic.target);
  const span = spanned?.diagnostic.span ?? null;
  const extra =
    at === null || span === null
      ? []
      : [
          {
            label: `Open shader editor at error line ${String(span.line)}`,
            run: () => {
              openShaderEditorAt(services, at.graph, at.node, span);
            },
          },
        ];
  const hasMenu = fixes.length + extra.length > 0;
  const variant = fault ? 'fault' : worst === 'Error' ? 'error' : worst === 'Warning' ? 'warn' : 'info';
  const glyph = fault ? FAULT_GLYPH : SEVERITY_GLYPH[worst];
  const count = diagnostics.length;
  const name = `${nodeLabel}: ${String(count)} ${SEVERITY_LABEL[worst]}${count === 1 ? '' : 's'}${
    fault ? ', faulted' : ''
  }${fixes.length > 0 ? `, ${String(fixes.length)} quick fix${fixes.length === 1 ? '' : 'es'}` : ''}`;

  return (
    <>
      <Tooltip
        content={
          <span className={css.diagTooltip}>
            {diagnostics.map((d, i) => (
              <span key={`${d.diagnostic.code}:${String(i)}`}>
                <span className={css.gutterCode}>{d.diagnostic.code}</span>
                {d.diagnostic.message}
              </span>
            ))}
          </span>
        }
      >
        <button
          ref={ref}
          type="button"
          className={css.diagBadge[variant]}
          aria-label={name}
          aria-haspopup={hasMenu ? 'menu' : undefined}
          data-severity={worst}
          onPointerDown={(e) => {
            e.stopPropagation();
          }}
          onClick={(e) => {
            e.stopPropagation();
            if (hasMenu) setMenu(ref.current);
          }}
        >
          <span aria-hidden="true">{glyph}</span>
          {count > 1 && <span aria-hidden="true">{count}</span>}
        </button>
      </Tooltip>
      {menu !== null && (
        <QuickFixMenu
          fixes={fixes}
          extra={extra}
          anchor={menu}
          onClose={() => {
            setMenu(null);
          }}
        />
      )}
    </>
  );
}
