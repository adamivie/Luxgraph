/**
 * Selection builder (07 §9.7): a query field with syntax highlighting and
 * autocomplete (prop names, tags, groups, model types, canvases), inline
 * parse errors from `stage.selection.resolve` (offset + message), live match
 * count and highlight on stage, "dynamic" chip (03 Q12); save as a named
 * selection or a group.
 *
 * Owner: stage agent.
 */

import { useEffect, useId, useMemo, useState } from 'react';

import { Button, StatusChip } from '@/design';
import {
  evaluateSelection,
  engineErrorSpan,
  type ErrorSpan,
  isDynamicSelection,
  type Json,
  localErrorSpan,
  MODEL_LABELS,
  parseSelectionText,
  PROP_MODEL_TYPES,
  renderSelection,
  type SelectionParseError,
  type SelectionResolveResult,
  selectionJson,
  tagIndex,
  namesOf,
  uniqueName,
} from '@/model';
import { LuxRpcError } from '@/net';
import { useServices } from '@/shell';

import * as css from './stage.css';
import { useStageDoc, useStageStoreApi } from './stageContext';
import { applyStage, newEntityId } from './stageEdits';

export interface SelectionBuilderProps {
  /** Initial text (e.g. from a canvas' members). */
  readonly initial?: string;
  /** Called with the parsed AST when the user applies it. */
  readonly onApply?: (expr: Json, canonical: string) => void;
  /** Accessible name of the query field. */
  readonly label?: string;
  /** `field`: a plain field label, for a builder inside a titled inspector section (W12). Default `title`. */
  readonly labelStyle?: 'title' | 'field';
}

interface Resolved {
  readonly text: string;
  readonly result: SelectionResolveResult | null;
}

const RESOLVE_MS = 150;

export function SelectionBuilder({
  initial = '',
  onApply,
  label = 'Selection query',
  labelStyle = 'title',
}: SelectionBuilderProps) {
  const services = useServices();
  const doc = useStageDoc();
  const store = useStageStoreApi();
  const id = useId();
  const [text, setText] = useState(initial);
  const [resolved, setResolved] = useState<Resolved>({ text: '', result: null });
  const local = useMemo(() => (text.trim() === '' ? null : parseSelectionText(text, doc)), [text, doc]);

  // Engine resolve (B3), debounced; the local parse is shown meanwhile and when B3 is absent.
  useEffect(() => {
    const client = services.host.connection?.client;
    if (client === undefined || text.trim() === '') return;
    let live = true;
    const t = setTimeout(() => {
      client.request('stage.selection.resolve', { text }).then(
        (res) => {
          if (live) setResolved({ text, result: res as SelectionResolveResult });
        },
        (err: unknown) => {
          if (live && !(err instanceof LuxRpcError && err.code === -32601)) setResolved({ text, result: null });
        },
      );
    }, RESOLVE_MS);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [text, services]);

  const remote = resolved.text === text ? resolved.result : null;
  let error: SelectionParseError | null = null;
  let span: ErrorSpan | null = null;
  let count: number | null = null;
  let canonical = '';
  let expr: Json | null = null;
  let dynamic = false;
  let props: readonly string[] = [];
  if (remote?.ok === true) {
    canonical = remote.canonical;
    expr = remote.expr;
    count = remote.count;
    dynamic = remote.dynamic;
  } else if (remote !== null) {
    error = remote.error;
    span = engineErrorSpan(text, remote.error);
  } else if (local !== null && !local.ok) {
    error = local.error;
    span = localErrorSpan(text, local.error);
  }
  if (local?.ok === true) {
    props = [...evaluateSelection(local.expr, doc)];
    if (remote === null) {
      canonical = renderSelection(local.expr, doc);
      expr = selectionJson(local.expr);
      dynamic = isDynamicSelection(local.expr);
    }
  }

  const suggestions = useMemo(() => {
    const out: string[] = ['all', 'none'];
    for (const p of Object.values(doc.props)) out.push(`prop:"${p.name}"`);
    for (const t of tagIndex(doc).keys()) out.push(`tag:${t}`);
    for (const g of Object.values(doc.groups)) out.push(`group:"${g.name}"`);
    for (const c of Object.values(doc.canvases)) out.push(`canvas:"${c.name}"`);
    for (const m of PROP_MODEL_TYPES) out.push(`model:${m}`);
    return out;
  }, [doc]);
  // Autocomplete the last term of the query.
  const head = text.replace(/[^\s|&!()-]*$/, '');
  const listId = `${id}-suggest`;
  const errId = `${id}-error`;

  const highlight = (): void => {
    store.getState().select(
      props.map((p) => ({ k: 'prop', id: p })),
      null,
      'replace',
    );
  };

  const save = async (kind: 'selection' | 'group'): Promise<void> => {
    if (expr === null) return;
    const base = canonical.length > 40 ? `${canonical.slice(0, 39)}…` : canonical;
    const name = uniqueName(base, namesOf(kind === 'selection' ? doc.selections : doc.groups));
    if (kind === 'selection') {
      await applyStage(
        services,
        [{ op: 'save_selection', selection: { id: newEntityId(), name, expr } }],
        'Save selection',
      );
    } else {
      await applyStage(
        services,
        [
          {
            op: 'add_group',
            group: {
              id: newEntityId(),
              name,
              members: props.map((p) => ({ kind: 'emitter' as const, id: { Prop: p } })),
            },
          },
        ],
        'Save as group',
      );
    }
  };

  return (
    <div className={css.inspector}>
      <label htmlFor={id} className={labelStyle === 'field' ? css.fieldLabel : css.sectionTitle}>
        {label}
      </label>
      <input
        id={id}
        className={css.selectionText}
        value={text}
        list={listId}
        spellCheck={false}
        autoComplete="off"
        placeholder='e.g. tag:roof & model:Matrix - prop:"Garage"'
        aria-invalid={error !== null || undefined}
        aria-describedby={error !== null ? errId : undefined}
        onChange={(e) => {
          setText(e.currentTarget.value);
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && expr !== null) {
            e.preventDefault();
            highlight();
            onApply?.(expr, canonical);
          }
        }}
      />
      <datalist id={listId}>
        {suggestions.map((s) => (
          <option key={s} value={`${head}${s}`} />
        ))}
      </datalist>
      {error !== null ? (
        <p id={errId} role="alert" className={css.error}>
          <span className={css.mono}>
            {text.slice(0, span?.start ?? 0)}
            <mark>{text.slice(span?.start ?? 0, span?.end ?? 0) || ' '}</mark>
            {text.slice(span?.end ?? 0)}
          </span>
          <br />
          {`Column ${String(span?.column ?? 1)}: ${error.message}`}
        </p>
      ) : (
        canonical !== '' && (
          <div className={css.actions} aria-live="polite">
            <StatusChip
              state="info"
              label="Matches"
              value={count === null ? `${String(props.length)} props` : `${count.toLocaleString('en-US')} px`}
            />
            {dynamic && <StatusChip state="warn" label="Dynamic" />}
            <span className={`${css.muted} ${css.mono}`} title="Canonical form">
              {canonical}
            </span>
          </div>
        )
      )}
      <div className={css.actions}>
        <Button
          size="compact"
          disabled={expr === null}
          onClick={() => {
            highlight();
            if (expr !== null) onApply?.(expr, canonical);
          }}
        >
          {onApply === undefined ? 'Select on stage' : 'Apply'}
        </Button>
        <Button size="compact" disabled={expr === null} onClick={() => void save('selection')}>
          Save selection
        </Button>
        <Button size="compact" disabled={expr === null || props.length === 0} onClick={() => void save('group')}>
          Save as group
        </Button>
      </div>
      <p className={css.muted}>
        Terms: prop:, tag:, group:, model: (
        {PROP_MODEL_TYPES.slice(0, 3)
          .map((m) => MODEL_LABELS[m])
          .join(', ')}
        …), canvas:, region(…); combine with | & - !
      </p>
    </div>
  );
}
