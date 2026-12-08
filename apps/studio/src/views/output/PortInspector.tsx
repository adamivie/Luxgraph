/**
 * Port inspector (07 §11.3, 09 C.2/C.4): the selected physical port. IC and
 * colour order (with the colour-order wizard), null pixels, reverse,
 * capacity and fuse current; the runs on the port with their address range
 * and start address (Auto, or pinned to a universe/channel, 09 C.2); walk
 * pixels and the wiring picture of the selected run's prop; identify the
 * port and per-port test patterns. Every edit is one undo entry.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useId, useState } from 'react';

import { Button, StatusChip } from '@/design';
import {
  colorOrderChoices,
  colorOrderText,
  type Controller,
  effectiveOrder,
  grouped,
  hasUniverses,
  icInfo,
  type Json,
  KNOWN_ICS,
  type Port,
  type PortField,
  portChannels,
  portLabel,
  type RunRef,
  setPortField,
  setStartAddress,
  startLabel,
  type StartAddress,
  type StripSegment,
  unpatchRun,
} from '@/model';
import { type SelRef, useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { ColorOrderWizard } from './ColorOrderWizard';
import { identifyController } from './DevicesPanel';
import { applyPatch, useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';
import { segmentRange } from './PortStrips';
import { startTest } from './tests';
import { usePatchData } from './usePatchData';
import { WalkPixels } from './WalkPixels';
import { WiringPicture } from './WiringPicture';

export interface PortInspectorProps {
  readonly selection: SelRef;
}

function Section({ title, children }: { readonly title: string; readonly children: ReactNode }) {
  const id = useId();
  return (
    <section className={css.section} aria-labelledby={id}>
      <h3 id={id} className={css.sectionTitle}>
        {title}
      </h3>
      {children}
    </section>
  );
}

function Field({ label, id, children }: { readonly label: string; readonly id: string; readonly children: ReactNode }) {
  return (
    <div className={css.field}>
      <label htmlFor={id}>{label}</label>
      <div className={css.fieldControls}>{children}</div>
    </div>
  );
}

/** A whole-number field that commits on Enter or blur (Escape reverts). */
function IntField({
  id,
  value,
  min,
  max,
  placeholder,
  onCommit,
}: {
  readonly id: string;
  readonly value: number | null;
  readonly min: number;
  readonly max?: number;
  readonly placeholder?: string;
  readonly onCommit: (v: number | null) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const shown = draft ?? (value === null ? '' : String(value));
  const commit = (): void => {
    if (draft === null) return;
    setDraft(null);
    const t = draft.trim();
    if (t === '') {
      if (placeholder !== undefined && value !== null) onCommit(null);
      return;
    }
    const n = Number(t);
    if (!Number.isInteger(n) || n < min || (max !== undefined && n > max) || n === value) return;
    onCommit(n);
  };
  return (
    <input
      id={id}
      className={css.input}
      style={{ width: '96px' }}
      inputMode="numeric"
      value={shown}
      placeholder={placeholder}
      onChange={(e) => {
        setDraft(e.target.value);
      }}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') commit();
        if (e.key === 'Escape') setDraft(null);
      }}
    />
  );
}

function num(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

function portOutput(port: Port): Record<string, unknown> {
  return typeof port.output === 'object' && port.output !== null && !Array.isArray(port.output)
    ? (port.output as Record<string, unknown>)
    : {};
}

/** Start-address editor of one run: Auto, or pinned to universe.channel (universe protocols only). */
function StartEditor({ controller, run, start }: { readonly controller: Controller; readonly run: RunRef; readonly start: StartAddress }) {
  const services = useServices();
  const id = useId();
  const set = (s: StartAddress): void => {
    void applyPatch(services, setStartAddress(run, s));
  };
  if (!hasUniverses(controller)) return <span className={css.runAddr}>{startLabel(start)}</span>;
  return (
    <span className={css.fieldControls}>
      <label className={css.srOnly} htmlFor={`${id}-kind`}>
        Start address of run {run.index + 1}
      </label>
      <select
        id={`${id}-kind`}
        className={css.select}
        value={start.kind}
        onChange={(e) => {
          set(e.target.value === 'auto' ? { kind: 'auto' } : { kind: 'pin', universe: 1, channel: 1 });
        }}
      >
        <option value="auto">Auto</option>
        <option value="pin">Pin</option>
      </select>
      {start.kind === 'pin' && (
        <>
          <label className={css.srOnly} htmlFor={`${id}-u`}>
            Universe
          </label>
          <IntField
            id={`${id}-u`}
            value={start.universe}
            min={0}
            max={63_999}
            onCommit={(u) => {
              if (u !== null) set({ kind: 'pin', universe: u, channel: start.channel });
            }}
          />
          <label className={css.srOnly} htmlFor={`${id}-ch`}>
            Channel
          </label>
          <IntField
            id={`${id}-ch`}
            value={start.channel}
            min={1}
            max={512}
            onCommit={(ch) => {
              if (ch !== null) set({ kind: 'pin', universe: start.universe, channel: ch });
            }}
          />
        </>
      )}
    </span>
  );
}

export function PortInspector({ selection }: PortInspectorProps): ReactNode {
  const services = useServices();
  const doc = useStageDoc();
  const data = usePatchData();
  const output = useOutputStoreApi();
  const selRun = useOutputUi((s) => s.run);
  const wizard = useOutputUi((s) => s.wizard !== null);
  const id = useId();
  if (selection.k !== 'port') return null;
  const c = doc.controllers[selection.id];
  const port = c?.ports.find((p) => p.index === selection.port);
  if (c === undefined || port === undefined) return <p className={css.hint}>This port no longer exists.</p>;
  const strip = data.controllers.find((m) => m.controller.id === c.id)?.strips.find((s) => s.port === port.index);
  const runs = (strip?.segments ?? []).filter(
    (s): s is Extract<StripSegment, { kind: 'run' } | { kind: 'gap' }> => s.kind !== 'null',
  );
  const edit = (field: PortField, value: Json): void => {
    const e = setPortField(c, port.index, field, value);
    if (e !== null) void applyPatch(services, e);
  };
  const channels = portChannels(port);
  const override = colorOrderText(port.color_order);
  const ic = icInfo(port.ic);
  const out = portOutput(port);
  const selectedRun =
    selRun !== null && selRun.controller === c.id && selRun.port === port.index ? selRun.index : null;
  const runSeg = runs.find((r) => r.run === selectedRun) ?? runs.find((r) => r.kind === 'run');
  const walkProp = runSeg?.kind === 'run' ? runSeg.prop : null;
  const used =
    strip === undefined
      ? null
      : strip.capacity === null
        ? `${grouped(strip.totalNodes)} pixels`
        : `${grouped(strip.totalNodes)} / ${grouped(strip.capacity)} pixels`;
  return (
    <div className={css.body} aria-label={`${c.name} ${portLabel(port.index)}`}>
      <div className={css.cardHead}>
        <h2 className={css.panelTitle}>
          {c.name} · {portLabel(port.index)}
        </h2>
        {used !== null && (
          <StatusChip
            state={strip !== undefined && strip.overflow > 0 ? 'error' : strip?.nearCapacity === true ? 'warn' : 'ok'}
            label={strip !== undefined && strip.overflow > 0 ? 'Over capacity' : 'Capacity'}
            value={used}
          />
        )}
      </div>
      <div className={css.fixRow}>
        <Button
          size="compact"
          disabled={!c.enabled}
          aria-label={`Identify ${portLabel(port.index)}`}
          onClick={() => {
            identifyController(services, c, port.index);
          }}
        >
          Identify
        </Button>
        <Button
          size="compact"
          onClick={() => {
            const target = { k: 'port', controller: c.id, port: port.index } as const;
            output.getState().setTestTarget(target);
            void startTest(services, target, { kind: 'color_order' }, output.getState().testLevel);
          }}
        >
          Test colour order
        </Button>
      </div>

      <Section title="Pixels">
        <Field label="IC" id={`${id}-ic`}>
          <select
            id={`${id}-ic`}
            className={css.select}
            value={ic?.id ?? (port.ic === null ? '' : port.ic)}
            onChange={(e) => {
              edit('ic', e.target.value === '' ? null : e.target.value);
            }}
          >
            <option value="">Not set</option>
            {KNOWN_ICS.map((i) => (
              <option key={i.id} value={i.id}>
                {i.name}
              </option>
            ))}
            {port.ic !== null && ic === null && <option value={port.ic}>{port.ic}</option>}
          </select>
        </Field>
        <Field label="Colour order" id={`${id}-order`}>
          <select
            id={`${id}-order`}
            className={css.select}
            value={override ?? ''}
            onChange={(e) => {
              const choice = colorOrderChoices(channels).find((o) => o.value === e.target.value);
              edit('color_order', choice === undefined ? null : choice.json);
            }}
          >
            <option value="">IC default ({ic?.defaultOrder ?? 'RGB'})</option>
            {colorOrderChoices(channels).map((o) => (
              <option key={o.value} value={o.value}>
                {o.value}
              </option>
            ))}
          </select>
          <Button
            size="compact"
            onClick={() => {
              output.getState().setWizard({ step: 'idle' });
            }}
          >
            Wizard…
          </Button>
        </Field>
        <p className={css.muted}>
          Sends <span className={css.monoText}>{effectiveOrder(port)}</span>, {channels} channels per pixel.
        </p>
        <Field label="Null pixels start" id={`${id}-ns`}>
          <IntField
            id={`${id}-ns`}
            value={port.null_pixels_start}
            min={0}
            onCommit={(v) => {
              edit('null_pixels_start', v ?? 0);
            }}
          />
        </Field>
        <Field label="Null pixels end" id={`${id}-ne`}>
          <IntField
            id={`${id}-ne`}
            value={port.null_pixels_end}
            min={0}
            onCommit={(v) => {
              edit('null_pixels_end', v ?? 0);
            }}
          />
        </Field>
        <Field label="Reverse" id={`${id}-rev`}>
          <input
            id={`${id}-rev`}
            type="checkbox"
            checked={port.reverse}
            onChange={(e) => {
              edit('reverse', e.target.checked);
            }}
          />
        </Field>
        <Field label="Capacity" id={`${id}-cap`}>
          <IntField
            id={`${id}-cap`}
            value={port.max_pixels}
            min={1}
            placeholder="unknown"
            onCommit={(v) => {
              edit('max_pixels', v);
            }}
          />
          <span className={css.muted}>pixels</span>
        </Field>
        <Field label="Fuse" id={`${id}-fuse`}>
          <IntField
            id={`${id}-fuse`}
            value={num(out['max_current_a'])}
            min={1}
            placeholder="not set"
            onCommit={(v) => {
              edit('output/max_current_a', v);
            }}
          />
          <span className={css.muted}>A</span>
        </Field>
      </Section>

      <Section title={`Runs (${String(runs.length)})`}>
        {runs.length === 0 ? (
          <p className={css.muted}>Nothing is patched to this port. Drag a string onto its strip.</p>
        ) : (
          <ul className={css.runList}>
            {runs.map((r) => {
              const ref: RunRef = { controller: c.id, port: port.index, index: r.run };
              const name = r.kind === 'run' ? `${r.propName} · string ${String(r.string + 1)}` : 'Gap';
              return (
                <li key={r.run} className={css.runItem} data-selected={selectedRun === r.run || undefined}>
                  <Button
                    size="compact"
                    aria-label={`Select run ${String(r.run + 1)}: ${name}`}
                    aria-pressed={selectedRun === r.run}
                    onClick={() => {
                      output.getState().selectRun(ref);
                    }}
                  >
                    {r.run + 1}
                  </Button>
                  <span>
                    <span className={css.runName}>{name}</span>
                    <span className={css.runAddr}>
                      {' '}
                      {grouped(r.nodes)} px{r.kind === 'run' ? ` · ${segmentRange(r)}` : ''}
                    </span>
                  </span>
                  <span className={css.fieldControls}>
                    {r.kind === 'run' && <StartEditor controller={c} run={ref} start={r.start} />}
                    <Button
                      size="compact"
                      aria-label={`Unpatch run ${String(r.run + 1)}`}
                      onClick={() => {
                        void applyPatch(services, unpatchRun(ref));
                      }}
                    >
                      ✕
                    </Button>
                  </span>
                </li>
              );
            })}
          </ul>
        )}
      </Section>

      {walkProp !== null && (
        <Section title={`Walk pixels · ${doc.props[walkProp]?.name ?? walkProp}`}>
          <WalkPixels prop={walkProp} />
          <WiringPicture prop={walkProp} />
        </Section>
      )}

      {wizard && (
        <ColorOrderWizard
          controller={c.id}
          port={port.index}
          onClose={() => {
            output.getState().setWizard(null);
          }}
        />
      )}
    </div>
  );
}
