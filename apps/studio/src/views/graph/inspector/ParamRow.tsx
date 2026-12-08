/**
 * One param row (07 §8.7): label, the widget for its `ParamWidgetKind`
 * (`paramWidgets.tsx`), value text, and state badges — `driven` (wired
 * in-graph: read-only, shows the incoming value), `⟳` structural (changing it
 * recompiles), `E` exposed on the subgraph. Context menu: Reset to default
 * (`set_param` null) · Expose on subgraph… · Copy param path. Learn MIDI/OSC,
 * modulation, automation, the `L` live-override badge and "Set as default"
 * (`live.capture`) arrive with M2's live slots and are not shown.
 *
 * Edit mode: continuous widgets run a gesture (`set_param` predicted inside a
 * gesture group) and commit one undo entry on release; Escape / cancel rolls
 * the gesture back. Show mode and the show lock make the row read-only with
 * the reason as its description.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';

import {
  effectiveValue,
  type EntityId,
  formatValue,
  type GraphTarget,
  isDefault,
  isStructural,
  type Json,
  nodePointer,
  type ParamDescriptor,
  storedForEdit,
  widgetKind,
} from '@/model';
import { useContextMenu, useServices } from '@/shell';

import { beginGraphGesture, type GraphGesture } from '../commands/graphEdits';
import { useGraphRead } from '../graphContext';
import { outerGraph, sendEdits } from '../panels/editAccess';
import { ExposeParamDialog } from '../panels/ExposeParamDialog';
import * as css from '../panels/graphPanels.css';
import { ParamWidget } from './paramWidgets';

export interface ParamRowProps {
  readonly target: GraphTarget;
  readonly node: EntityId;
  readonly param: ParamDescriptor;
  /** Stored value (undefined = default). */
  readonly stored: Json | undefined;
  /** Wired in-graph (`{"Param": key}` edge): read-only. */
  readonly driven: boolean;
  readonly exposedAs: string | null;
  readonly readOnly: boolean;
  /** Further same-type nodes of a multi-selection edited together (one envelope per edit). */
  readonly alsoNodes?: readonly EntityId[];
}

/** Minimum spacing of gesture envelopes while dragging (latest value wins). */
export const GESTURE_SEND_MS = 33;

/**
 * Edit plumbing of one param: a gesture with throttled sends for continuous
 * widgets, single envelopes for discrete commits, and a local draft that
 * shows the value under the pointer until the prediction / patch lands.
 */
function useParamEdit(target: GraphTarget, nodes: readonly EntityId[], param: ParamDescriptor) {
  const services = useServices();
  const [draft, setDraft] = useState<Json | undefined>(undefined);
  const gesture = useRef<Promise<GraphGesture | null> | null>(null);
  const pending = useRef<Json | undefined>(undefined);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const label = `Set ${param.label}`;

  const edit = useCallback(
    (value: Json) => {
      const v = storedForEdit(param.spec, value);
      return v === undefined
        ? []
        : nodes.map((node) => ({ kind: 'set_param' as const, node, param: param.key, value: v }));
    },
    [nodes, param],
  );

  const flush = useCallback(async (): Promise<void> => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
    const value = pending.current;
    pending.current = undefined;
    const g = gesture.current === null ? null : await gesture.current;
    if (value !== undefined && g !== null) await g.send(edit(value));
  }, [edit]);

  useEffect(
    () => () => {
      if (timer.current !== null) clearTimeout(timer.current);
    },
    [],
  );

  return {
    draft,
    start: () => {
      if (gesture.current !== null) return;
      const initial = outerGraph(services, target);
      if (initial === null) return;
      gesture.current = beginGraphGesture(services, target, () => outerGraph(services, target) ?? initial, label);
    },
    change: (value: Json) => {
      setDraft(value);
      pending.current = value;
      if (gesture.current === null) {
        // A change without a gesture (programmatic step): one envelope.
        const edits = edit(value);
        if (edits.length > 0) void sendEdits(services, target, edits, label);
        return;
      }
      timer.current ??= setTimeout(() => {
        timer.current = null;
        void flush();
      }, GESTURE_SEND_MS);
    },
    end: async (commit: boolean) => {
      const started = gesture.current;
      if (started === null) return;
      if (commit) await flush();
      else pending.current = undefined;
      gesture.current = null;
      const g = await started;
      if (g !== null) await g.end(commit);
      setDraft(undefined);
    },
    commit: async (value: Json) => {
      const edits = edit(value);
      if (edits.length === 0) return;
      setDraft(value);
      await sendEdits(services, target, edits, label);
      setDraft(undefined);
    },
    reset: () =>
      sendEdits(
        services,
        target,
        nodes.map((node) => ({ kind: 'set_param' as const, node, param: param.key, value: null })),
        `Reset ${param.label}`,
      ),
  };
}

const NO_NODES: readonly EntityId[] = [];

export function ParamRow({
  target,
  node,
  param,
  stored,
  driven,
  exposedAs,
  readOnly,
  alsoNodes = NO_NODES,
}: ParamRowProps): ReactElement {
  const services = useServices();
  const kind = widgetKind(param.spec);
  const nodes = useMemo(() => [node, ...alsoNodes], [node, alsoNodes]);
  const p = useParamEdit(target, nodes, param);
  const value = p.draft ?? effectiveValue(param, stored);
  const disabled = readOnly || driven;
  const structural = isStructural(param);
  const graph = useGraphRead(target)?.graph ?? null;
  const [exposing, setExposing] = useState(false);
  const labelId = useId();
  const canExpose = !readOnly && graph !== null && (target.chain.length > 0 || graph.kind === 'Library');
  const path = `${nodePointer(target, node)}/params/${param.key}`;

  const menu = useContextMenu(`${param.label} param`, () => [
    {
      label: 'Reset to default',
      disabled: readOnly || stored === undefined || isDefault(param.spec, value),
      onSelect: () => void p.reset(),
    },
    {
      label: 'Expose on subgraph…',
      disabled: !canExpose,
      onSelect: () => {
        setExposing(true);
      },
    },
    {
      label: 'Copy param path',
      onSelect: () => {
        navigator.clipboard.writeText(path).then(
          () => services.toasts.push({ severity: 'info', message: `Copied ${path}`, key: 'graph:copy-path' }),
          () =>
            services.toasts.push({ severity: 'warn', message: 'Clipboard is not available.', key: 'graph:copy-path' }),
        );
      },
    },
  ]);

  return (
    <div
      className={css.paramRow}
      role="group"
      aria-labelledby={labelId}
      data-param={param.key}
      data-kind={kind}
      onContextMenu={menu.onContextMenu}
      onKeyDown={menu.onKeyDown}
    >
      <span id={labelId} className={css.paramLabel} title={param.doc === '' ? param.label : param.doc}>
        {param.label}
      </span>
      <div className={css.paramWidget}>
        <ParamWidget
          kind={kind}
          spec={param.spec}
          label={param.label}
          value={value}
          disabled={disabled}
          onGestureStart={p.start}
          onChange={p.change}
          onGestureEnd={(commit) => void p.end(commit)}
          onCommit={(v) => void p.commit(v)}
        />
      </div>
      <span className={css.paramBadges}>
        {driven && (
          <span
            className={css.badge.driven}
            title={`Driven by a wire: ${formatValue(param.spec, value)}`}
            aria-label="driven by a wire"
          >
            ⇠
          </span>
        )}
        {structural && (
          <span
            className={css.badge.structural}
            title="Structural: changing it recompiles the graph"
            aria-label="structural"
          >
            ⟳
          </span>
        )}
        {exposedAs !== null && (
          <span
            className={css.badge.exposed}
            title={`Exposed on the subgraph as “${exposedAs}”`}
            aria-label={`exposed as ${exposedAs}`}
          >
            E
          </span>
        )}
      </span>
      {exposing && graph !== null && (
        <ExposeParamDialog
          target={target}
          node={node}
          param={param.key}
          existing={graph.exposed}
          onClose={() => {
            setExposing(false);
          }}
        />
      )}
    </div>
  );
}
