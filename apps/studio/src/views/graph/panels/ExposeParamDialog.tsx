/**
 * "Expose on subgraph…" (07 §8.5): key (validated `[a-z0-9_]+`, unique),
 * label, group and the map curve (identity or linear lo/hi for numeric
 * params), adding further inner targets to an existing key. Sends
 * `expose_param` on the subgraph's graph; "Unexpose" sends `unexpose_param`.
 * The subgraph node's inspector then shows the exposed params as ordinary
 * param rows (`set_param` on the host node).
 *
 * Inline subgraphs are not document graphs, so on them the change is the one
 * `set_subgraph` rewrite of `editAccess.graphOpAt` against engines without `graph.at.v1`.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useId, useMemo, useRef, useState } from 'react';

import { Button, SegmentedControl, Select, ValueField } from '@/design';
import { type EntityId, type ExposedParamDoc, type GraphTarget, type Json, type MapCurveDoc } from '@/model';
import { Dialog, useServices } from '@/shell';

import { useCatalogue, useGraphRead } from '../graphContext';
import { sendGraphOp, withMapEntry } from './editAccess';
import * as css from './graphPanels.css';

export interface ExposeParamDialogProps {
  /** The (inline or library) graph declaring the param. */
  readonly target: GraphTarget;
  readonly node: EntityId;
  readonly param: string;
  readonly existing: readonly ExposedParamDoc[];
  readonly onClose: () => void;
}

export const EXPOSED_KEY_PATTERN = /^[a-z0-9_]+$/;

/** Validation message of a new exposed key, or null when it is usable. */
export function exposedKeyError(key: string, existing: readonly ExposedParamDoc[]): string | null {
  if (key === '') return 'Enter a key.';
  if (!EXPOSED_KEY_PATTERN.test(key)) return 'Use lowercase letters, digits and _ only.';
  if (existing.some((e) => e.key === key)) return 'This key is already exposed: choose “Add to existing”.';
  return null;
}

/** A key suggestion from the param key (`Hue Shift` → `hue_shift`, unique). */
export function suggestKey(param: string, existing: readonly ExposedParamDoc[]): string {
  const base =
    param
      .toLowerCase()
      .replace(/[^a-z0-9_]+/g, '_')
      .replace(/^_+|_+$/g, '') || 'param';
  let key = base;
  for (let i = 2; existing.some((e) => e.key === key); i += 1) key = `${base}_${String(i)}`;
  return key;
}

function mapJson(map: MapCurveDoc): Json {
  switch (map.kind) {
    case 'identity':
      return 'Identity';
    case 'linear':
      return { Linear: { lo: map.lo, hi: map.hi } };
    case 'other':
      return map.json;
  }
}

/** Wire JSON of an exposed param (`ExposedParam`, 02 §4.3). */
export function exposedJson(p: ExposedParamDoc): Json {
  const out: Record<string, Json> = {
    key: p.key,
    label: p.label,
    targets: p.targets.map((t) => {
      const target: Record<string, Json> = { node: t.node, param: t.param };
      if (t.map.kind !== 'identity') target['map'] = mapJson(t.map);
      return target;
    }),
  };
  if (p.default !== null) out['default'] = p.default;
  if (p.group !== null) out['group'] = p.group;
  return out;
}

type Mode = 'new' | 'add';

export function ExposeParamDialog({ target, node, param, existing, onClose }: ExposeParamDialogProps): ReactElement {
  const services = useServices();
  const graph = useGraphRead(target)?.graph ?? null;
  const catalogue = useCatalogue(target.root);
  const nodeDoc = graph?.nodes.get(node);
  const descriptor = nodeDoc === undefined ? undefined : catalogue.get(nodeDoc.ty);
  const spec = descriptor?.params.find((p) => p.key === param);
  const numeric = spec !== undefined && (spec.spec.kind === 'float' || spec.spec.kind === 'int');
  const current = existing.find((e) => e.targets.some((t) => t.node === node && t.param === param)) ?? null;

  const [mode, setMode] = useState<Mode>('new');
  const [key, setKey] = useState(() => suggestKey(param, existing));
  const [label, setLabel] = useState(spec?.label ?? param);
  const [group, setGroup] = useState('');
  const [addTo, setAddTo] = useState<string | null>(existing[0]?.key ?? null);
  const [curve, setCurve] = useState<'identity' | 'linear'>('identity');
  const range = spec?.spec.kind === 'float' || spec?.spec.kind === 'int' ? spec.spec : null;
  const [lo, setLo] = useState(range?.min ?? 0);
  const [hi, setHi] = useState(range?.max ?? 1);
  const [busy, setBusy] = useState(false);
  const keyRef = useRef<HTMLInputElement | null>(null);
  const ids = { key: useId(), label: useId(), group: useId(), error: useId() };

  const error = mode === 'new' ? exposedKeyError(key, existing) : addTo === null ? 'Choose a key.' : null;
  const next = useMemo((): ExposedParamDoc | null => {
    const map: MapCurveDoc = curve === 'linear' && numeric ? { kind: 'linear', lo, hi } : { kind: 'identity' };
    if (mode === 'new') {
      return {
        key,
        label: label.trim() || key,
        targets: [{ node, param, map }],
        default: null,
        group: group.trim() || null,
      };
    }
    const base = existing.find((e) => e.key === addTo);
    if (base === undefined) return null;
    return {
      ...base,
      targets: [...base.targets.filter((t) => !(t.node === node && t.param === param)), { node, param, map }],
    };
  }, [mode, key, label, group, addTo, existing, node, param, curve, numeric, lo, hi]);

  const submit = async (): Promise<void> => {
    if (error !== null || next === null || busy) return;
    setBusy(true);
    const json = exposedJson(next);
    const ok = await sendGraphOp(
      services,
      target,
      { op: 'expose_param', graph: target.root, param: json },
      (inner) => withMapEntry(inner, 'exposed', next.key, json),
      `Expose ${next.label}`,
    );
    setBusy(false);
    if (ok) onClose();
  };

  const unexpose = async (p: ExposedParamDoc): Promise<void> => {
    setBusy(true);
    const ok = await sendGraphOp(
      services,
      target,
      { op: 'unexpose_param', graph: target.root, key: p.key },
      (inner) => withMapEntry(inner, 'exposed', p.key, null),
      `Unexpose ${p.label || p.key}`,
    );
    setBusy(false);
    if (ok) onClose();
  };

  return (
    <Dialog
      title="Expose on subgraph"
      description={`${spec?.label ?? param} of ${nodeDoc?.label ?? descriptor?.label ?? node} becomes a param of the subgraph node.`}
      onClose={onClose}
      initialFocus={keyRef}
      onSubmit={() => void submit()}
      footer={
        <div className={css.actions}>
          {current !== null && (
            <Button variant="safety" disabled={busy} onClick={() => void unexpose(current)}>
              Unexpose “{current.key}”
            </Button>
          )}
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={error !== null || busy} onClick={() => void submit()}>
            Expose
          </Button>
        </div>
      }
    >
      <div className={css.pickerBody}>
        {existing.length > 0 && (
          <SegmentedControl
            label="Expose as"
            size="sm"
            value={mode}
            onChange={setMode}
            options={[
              { value: 'new', label: 'New key' },
              { value: 'add', label: 'Add to existing' },
            ]}
          />
        )}
        {mode === 'new' ? (
          <>
            <label htmlFor={ids.key} className={css.paramLabel}>
              Key
            </label>
            <input
              id={ids.key}
              ref={keyRef}
              className={css.textField}
              value={key}
              aria-invalid={error !== null || undefined}
              aria-describedby={ids.error}
              spellCheck={false}
              onChange={(e) => {
                setKey(e.target.value);
              }}
            />
            <label htmlFor={ids.label} className={css.paramLabel}>
              Label
            </label>
            <input
              id={ids.label}
              className={css.textField}
              value={label}
              onChange={(e) => {
                setLabel(e.target.value);
              }}
            />
            <label htmlFor={ids.group} className={css.paramLabel}>
              Group (optional)
            </label>
            <input
              id={ids.group}
              className={css.textField}
              value={group}
              onChange={(e) => {
                setGroup(e.target.value);
              }}
            />
          </>
        ) : (
          <Select
            label="Existing key"
            value={addTo}
            options={existing.map((e) => ({
              value: e.key,
              label: e.label || e.key,
              detail: `${String(e.targets.length)} target${e.targets.length === 1 ? '' : 's'}`,
            }))}
            onChange={setAddTo}
          />
        )}
        {numeric && range !== null && (
          <>
            <SegmentedControl
              label="Map curve"
              size="sm"
              value={curve}
              onChange={setCurve}
              options={[
                { value: 'identity', label: 'Identity' },
                { value: 'linear', label: 'Linear' },
              ]}
            />
            {curve === 'linear' && (
              <div className={css.vecFields}>
                <ValueField label="Low" value={lo} min={range.min} max={range.max} onChange={setLo} />
                <ValueField label="High" value={hi} min={range.min} max={range.max} onChange={setHi} />
              </div>
            )}
          </>
        )}
        <span id={ids.error} className={css.summary} role={error === null ? undefined : 'alert'}>
          {error ?? ''}
        </span>
      </div>
    </Dialog>
  );
}
