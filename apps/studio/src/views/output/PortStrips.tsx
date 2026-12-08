/**
 * Port strips (07 §11.3, 09 C.2): one strip per physical port, runs drawn as
 * proportional segments in the prop's swatch with their derived address
 * range, null pixels and gaps, a capacity mark and the red overflow region.
 * Drag a string from "Unpatched strings" (or a run from another strip) onto
 * a strip to patch or move it; every drop is one undo entry. Keyboard: Enter
 * on an unpatched string appends it to the selected port; on a run, Delete
 * unpatches, Alt+←/→ reorders, Alt+↑/↓ moves it to the previous/next port.
 *
 * Owner: patch agent.
 */

import { type DragEvent, type KeyboardEvent, type ReactNode, useState } from 'react';

import {
  type DropTarget,
  effectiveEmitterOrder,
  formatByte,
  formatUniverseAddress,
  grouped,
  modelStrings,
  moveRun,
  patchProp,
  type PortStripModel,
  type RunRef,
  type StageDoc,
  type StripSegment,
  stringNodeCount,
  SWATCH_COUNT,
  unpatchRun,
} from '@/model';
import { useContextMenu, useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { applyPatch, useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';
import { swatchColor } from './swatch';
import { usePatchData } from './usePatchData';

export interface PortStripsProps {
  readonly controller: string;
}

/** Drag payload MIME types (a patched run; an unpatched prop string). */
export const RUN_MIME = 'application/x-luxgraph-run';
export const STRING_MIME = 'application/x-luxgraph-string';

/** A prop string not patched to any port. */
export interface UnpatchedString {
  readonly prop: string;
  readonly propName: string;
  readonly string: number;
  readonly nodes: number;
  readonly swatch: number;
}

/** Strings of enabled props that no port carries (emitter order, then string order). */
export function unpatchedStrings(doc: StageDoc): readonly UnpatchedString[] {
  const patched = new Set<string>();
  for (const c of Object.values(doc.controllers))
    for (const p of c.ports)
      for (const r of p.runs)
        if ('String' in r && 'Prop' in r.String.emitter)
          patched.add(`${r.String.emitter.Prop}#${String(r.String.string)}`);
  const out: UnpatchedString[] = [];
  effectiveEmitterOrder(doc).forEach((e, i) => {
    if (!('Prop' in e)) return;
    const prop = doc.props[e.Prop];
    if (!prop?.enabled) return;
    const n = modelStrings(prop.model);
    for (let s = 0; s < n; s += 1) {
      if (patched.has(`${prop.id}#${String(s)}`)) continue;
      out.push({
        prop: prop.id,
        propName: prop.name,
        string: s,
        nodes: stringNodeCount(prop.model, s),
        swatch: i % SWATCH_COUNT,
      });
    }
  });
  return out;
}

/** Address range text of a run segment ("U1.1–U1.510", "byte 1–byte 30", or the requested start). */
export function segmentRange(s: Extract<StripSegment, { kind: 'run' }>): string {
  const r = s.range;
  if (r?.first !== null && r?.first !== undefined && r.last !== null) {
    // The last node's last channel (its address part spans `len` channels).
    const end = r.last.channel + Math.max(1, r.last.len) - 1;
    return `${formatUniverseAddress(r.first.universe, r.first.channel)}–${formatUniverseAddress(r.last.universe, end)}`;
  }
  if (r?.byte_first !== null && r?.byte_first !== undefined && r.byte_last !== null)
    return `${formatByte(r.byte_first)}–${formatByte(r.byte_last)}`;
  return s.start.kind === 'auto' ? 'auto' : 'pinned';
}

/** The visible text of a run segment ("Roofline · string 1"); the accessible name starts with it. */
export function segmentText(s: Extract<StripSegment, { kind: 'run' }>): string {
  return `${s.propName} · string ${String(s.string + 1)}`;
}

export function segmentLabel(s: Extract<StripSegment, { kind: 'run' }>): string {
  const status = s.status === 'ok' ? '' : `, ${s.status}`;
  return `${segmentText(s)}: run ${String(s.run + 1)}, ${grouped(s.nodes)} pixels, ${segmentRange(s)}${status}`;
}

interface DragPayload {
  readonly run?: RunRef;
  readonly str?: { readonly prop: string; readonly string: number };
}

function readPayload(e: DragEvent): DragPayload | null {
  try {
    const run = e.dataTransfer.getData(RUN_MIME);
    if (run !== '') return { run: JSON.parse(run) as RunRef };
    const str = e.dataTransfer.getData(STRING_MIME);
    if (str !== '') return { str: JSON.parse(str) as { prop: string; string: number } };
  } catch {
    return null;
  }
  return null;
}

function hasPayload(e: DragEvent): boolean {
  const t = e.dataTransfer.types;
  return t.includes(RUN_MIME) || t.includes(STRING_MIME);
}

/** Run insertion index for a drop at clientX over a strip track (before the first run whose middle is right of it). */
function dropIndex(track: HTMLElement, clientX: number): number {
  const runs = [...track.querySelectorAll<HTMLElement>('[data-run]')];
  for (const el of runs) {
    const b = el.getBoundingClientRect();
    if (clientX < b.left + b.width / 2) return Number(el.dataset['run']);
  }
  return runs.length;
}

function RunSegment({
  model,
  s,
  ports,
  selected,
}: {
  readonly model: PortStripModel;
  readonly s: Extract<StripSegment, { kind: 'run' }> | Extract<StripSegment, { kind: 'gap' }>;
  readonly ports: readonly number[];
  readonly selected: boolean;
}) {
  const services = useServices();
  const output = useOutputStoreApi();
  const ref: RunRef = { controller: model.controller, port: model.port, index: s.run };
  const runs = model.segments.filter((x) => x.kind !== 'null').length;
  const label = s.kind === 'run' ? segmentLabel(s) : `gap: run ${String(s.run + 1)}, ${grouped(s.nodes)} dark pixels`;
  const select = (): void => {
    output.getState().selectRun(ref);
    services.ui.getState().select({ k: 'port', id: model.controller, port: model.port });
  };
  const move = (to: RunRef): void => {
    void applyPatch(services, moveRun(ref, to));
  };
  const portStep = (d: -1 | 1): number | null => {
    const at = ports.indexOf(model.port);
    return ports[at + d] ?? null;
  };
  const menu = useContextMenu(label, () => {
    const prev = portStep(-1);
    const next = portStep(1);
    return [
      {
        label: 'Move earlier',
        disabled: s.run === 0,
        onSelect: () => {
          move({ ...ref, index: s.run - 1 });
        },
      },
      {
        label: 'Move later',
        disabled: s.run >= runs - 1,
        onSelect: () => {
          move({ ...ref, index: s.run + 1 });
        },
      },
      ...(prev === null
        ? []
        : [
            {
              label: `Move to port ${String(prev + 1)}`,
              onSelect: () => {
                move({ ...ref, port: prev, index: 0 });
              },
            },
          ]),
      ...(next === null
        ? []
        : [
            {
              label: `Move to port ${String(next + 1)}`,
              onSelect: () => {
                move({ ...ref, port: next, index: 0 });
              },
            },
          ]),
      {
        label: 'Unpatch',
        danger: true,
        separatorBefore: true,
        onSelect: () => void applyPatch(services, unpatchRun(ref)),
      },
    ];
  });
  const onKeyDown = (e: KeyboardEvent<HTMLSpanElement>): void => {
    if (!e.altKey && (e.key === 'Enter' || e.key === ' ')) {
      e.preventDefault();
      select();
      return;
    }
    if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault();
      void applyPatch(services, unpatchRun(ref));
      return;
    }
    if (!e.altKey) {
      menu.onKeyDown(e);
      return;
    }
    if (e.key === 'ArrowLeft' && s.run > 0) move({ ...ref, index: s.run - 1 });
    else if (e.key === 'ArrowRight' && s.run < runs - 1) move({ ...ref, index: s.run + 1 });
    else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      const p = portStep(e.key === 'ArrowUp' ? -1 : 1);
      if (p !== null) move({ ...ref, port: p, index: 0 });
    } else return;
    e.preventDefault();
  };
  // A focusable span, not a <button>: Chromium never starts an HTML5 drag from a button.
  return (
    <span
      role="button"
      tabIndex={0}
      data-run={s.run}
      data-selected={selected || undefined}
      className={
        s.kind === 'run' ? `${css.segment} ${css.segmentStatus[s.status]}` : `${css.segment} ${css.gapSegment}`
      }
      style={{
        flexGrow: Math.max(1, s.nodes),
        flexBasis: 0,
        ...(s.kind === 'run' ? { background: swatchColor(s.swatch) } : {}),
      }}
      aria-label={label}
      title={label}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.setData(RUN_MIME, JSON.stringify(ref));
        e.dataTransfer.effectAllowed = 'move';
      }}
      onClick={select}
      onContextMenu={menu.onContextMenu}
      onKeyDown={onKeyDown}
    >
      {s.kind === 'run' ? segmentText(s) : 'gap'}
    </span>
  );
}

function Strip({ model, ports }: { readonly model: PortStripModel; readonly ports: readonly number[] }) {
  const services = useServices();
  const output = useOutputStoreApi();
  const sel = useOutputUi((s) => (s.controller === model.controller && s.port === model.port ? s : null));
  const [over, setOver] = useState(false);
  const scale = Math.max(model.totalNodes, model.capacity ?? 0, 1);
  const runCount = model.segments.filter((x) => x.kind !== 'null').length;
  const selectPort = (): void => {
    output.getState().selectPort(model.controller, model.port);
    services.ui.getState().select({ k: 'port', id: model.controller, port: model.port });
  };
  const onDrop = (e: DragEvent<HTMLDivElement>): void => {
    setOver(false);
    const payload = readPayload(e);
    if (payload === null) return;
    e.preventDefault();
    const index = dropIndex(e.currentTarget, e.clientX);
    const to: DropTarget = { controller: model.controller, port: model.port, index };
    if (payload.str !== undefined) {
      void applyPatch(services, patchProp(payload.str.prop, [payload.str.string], to));
    } else if (payload.run !== undefined) {
      const from = payload.run;
      const same = from.controller === to.controller && from.port === to.port;
      // `to.index` counts after the removal of the moved run.
      const target = same && from.index < index ? index - 1 : index;
      if (same && target === from.index) return;
      void applyPatch(services, moveRun(from, { ...to, index: target }));
    }
  };
  const used =
    model.capacity === null ? grouped(model.totalNodes) : `${grouped(model.totalNodes)} / ${grouped(model.capacity)}`;
  return (
    <div className={css.strip} data-selected={sel !== null || undefined} data-drop={over || undefined}>
      <button type="button" className={css.stripLabel} onClick={selectPort} aria-pressed={sel !== null}>
        <span>{model.label}</span>{' '}
        <span className={css.muted}>
          {runCount === 0 ? 'empty' : `${String(runCount)} run${runCount === 1 ? '' : 's'}`}
        </span>
      </button>
      <div
        className={css.stripTrack}
        role="group"
        aria-label={`${model.label} runs`}
        onDragOver={(e) => {
          if (!hasPayload(e)) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = e.dataTransfer.types.includes(RUN_MIME) ? 'move' : 'copy';
          setOver(true);
        }}
        onDragLeave={() => {
          setOver(false);
        }}
        onDrop={onDrop}
      >
        {model.segments.map((s) =>
          s.kind === 'null' ? (
            <span
              key={`null-${s.at}`}
              className={css.nullSegment}
              style={{ flexGrow: s.nodes, flexBasis: 0 }}
              title={`${grouped(s.nodes)} null pixels`}
            >
              {s.nodes}
            </span>
          ) : (
            <RunSegment
              key={`run-${String(s.run)}`}
              model={model}
              s={s}
              ports={ports}
              selected={sel?.run?.index === s.run}
            />
          ),
        )}
        {model.capacity !== null && model.totalNodes < model.capacity && (
          <span style={{ flexGrow: model.capacity - model.totalNodes, flexBasis: 0 }} aria-hidden />
        )}
        {model.capacity !== null && model.overflow > 0 && (
          <span
            className={css.overflowSegment}
            style={{ left: `${String((model.capacity / scale) * 100)}%` }}
            aria-hidden
          >
            +{grouped(model.overflow)}
          </span>
        )}
        {model.nearCapacity && model.overflow === 0 && model.capacity !== null && (
          <span
            className={css.capacityMark}
            style={{ left: `${String(((0.9 * model.capacity) / scale) * 100)}%` }}
            title="90 % of the port's capacity"
            aria-hidden
          />
        )}
      </div>
      <span className={css.stripMeta}>
        <span>{used} px</span>
        {model.first !== null && <span>{formatUniverseAddress(model.first.universe, model.first.channel)}</span>}
        {model.overflow > 0 && <span className={css.error}>{grouped(model.overflow)} over</span>}
      </span>
    </div>
  );
}

function UnpatchedList({ controller }: { readonly controller: string }) {
  const services = useServices();
  const doc = useStageDoc();
  const port = useOutputUi((s) => (s.controller === controller ? s.port : null));
  const list = unpatchedStrings(doc);
  if (list.length === 0) return <p className={css.muted}>Every string of every enabled prop is patched.</p>;
  const target = doc.controllers[controller]?.ports.find((p) => p.index === port) ?? null;
  return (
    <ul className={css.unpatched} aria-label="Unpatched strings">
      {list.map((u) => (
        <li key={`${u.prop}#${String(u.string)}`}>
          <span
            role="button"
            tabIndex={0}
            className={css.chipButton}
            draggable
            title={
              target === null
                ? 'Drag onto a port, or select a port first and press Enter'
                : `Enter patches to port ${String(target.index + 1)}`
            }
            onDragStart={(e) => {
              e.dataTransfer.setData(STRING_MIME, JSON.stringify({ prop: u.prop, string: u.string }));
              e.dataTransfer.effectAllowed = 'copy';
            }}
            onKeyDown={(e) => {
              if (e.key !== 'Enter' && e.key !== ' ') return;
              e.preventDefault();
              e.currentTarget.click();
            }}
            onClick={() => {
              if (target === null) {
                services.toasts.push({
                  severity: 'info',
                  message: 'Select a port, then press Enter on a string (or drag it onto a port).',
                  key: 'output:select-port',
                });
                return;
              }
              void applyPatch(
                services,
                patchProp(u.prop, [u.string], { controller, port: target.index, index: target.runs.length }),
              );
            }}
          >
            <span className={css.swatchDot} style={{ background: swatchColor(u.swatch) }} aria-hidden />
            {u.propName} · string {u.string + 1} <span className={css.muted}>{grouped(u.nodes)} px</span>
          </span>
        </li>
      ))}
    </ul>
  );
}

export function PortStrips({ controller }: PortStripsProps): ReactNode {
  const data = usePatchData();
  const model = data.controllers.find((m) => m.controller.id === controller);
  if (model === undefined) return <p className={css.hint}>This controller no longer exists.</p>;
  const ports = model.strips.map((s) => s.port);
  return (
    <div className={css.strips}>
      {model.strips.length === 0 ? (
        <p className={css.hint}>This controller has no ports.</p>
      ) : (
        model.strips.map((s) => <Strip key={s.port} model={s} ports={ports} />)
      )}
      <section aria-label="Unpatched">
        <h3 className={css.sectionTitle}>Unpatched strings</h3>
        <UnpatchedList controller={controller} />
      </section>
      {data.status === 'unavailable' && (
        <p className={css.muted}>
          Address ranges appear when the engine answers <span className={css.monoText}>patch.summary</span>.
        </p>
      )}
    </div>
  );
}
