/**
 * Import flow (07 §9.6): file drop / Import… → detect format (M1: CSV/JSON
 * points; xLights formats are refused by the engine with a clear message,
 * M1e deviation) → options (units, scale, axis mapping) → dry run
 * (`cmd.apply {dry_run: true}`) → review (report + 3D ghost diff) → apply
 * as one undo entry → frame the new content.
 *
 * Owner: stage agent.
 */

import { useEffect, useId, useRef, useState } from 'react';

import { Button, StatusChip } from '@/design';
import { type ImportFormat, stageCommand } from '@/model';
import { type Diagnostic, LuxRpcError } from '@/net';
import { Dialog, reportFailure, useServices } from '@/shell';

import { Row } from './controls';
import * as css from './stage.css';
import { emitStageEvent } from './stageActions';
import { useStageStoreApi } from './stageContext';

export interface ImportDialogProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly file?: File;
}

export type ImportUnits = 'm' | 'cm' | 'mm' | 'in' | 'ft';
export type ImportAxes = 'y_up' | 'z_up';

const UNIT_M: Readonly<Record<ImportUnits, number>> = { m: 1, cm: 0.01, mm: 0.001, in: 0.0254, ft: 0.3048 };

/** Detects the import format from the file name and content. */
export function detectFormat(name: string, text: string): ImportFormat | null {
  const lower = name.toLowerCase();
  if (lower.endsWith('.xmodel')) return 'xlights_xmodel';
  if (lower.includes('rgbeffects')) return 'xlights_rgb_effects';
  if (lower.includes('networks') && lower.endsWith('.xml')) return 'xlights_networks';
  if (lower.endsWith('.csv') || lower.endsWith('.json') || lower.endsWith('.txt')) return 'points';
  const t = text.trimStart();
  if (t.startsWith('<'))
    return t.includes('<networks')
      ? 'xlights_networks'
      : t.includes('<xrgb')
        ? 'xlights_rgb_effects'
        : 'xlights_xmodel';
  if (t.startsWith('[') || t.startsWith('{') || /^[\s\d.,;+-eExyzXYZ]+$/.test(t.slice(0, 512))) return 'points';
  return null;
}

/** Parses CSV (`x,y,z` with optional header) or JSON (`[[x,y,z],…]` / `[{x,y,z},…]`) points. */
export function parsePoints(text: string): [number, number, number][] | string {
  const t = text.trim();
  if (t.startsWith('[') || t.startsWith('{')) {
    let raw: unknown;
    try {
      raw = JSON.parse(t);
    } catch {
      return 'The file is not valid JSON.';
    }
    const list: unknown =
      typeof raw === 'object' && raw !== null && !Array.isArray(raw) ? (raw as { points?: unknown }).points : raw;
    if (!Array.isArray(list)) return 'Expected a JSON array of points.';
    const out: [number, number, number][] = [];
    for (const p of list as unknown[]) {
      const v = Array.isArray(p)
        ? (p as unknown[])
        : typeof p === 'object' && p !== null
          ? [
              (p as Record<string, unknown>)['x'],
              (p as Record<string, unknown>)['y'],
              (p as Record<string, unknown>)['z'] ?? 0,
            ]
          : [];
      const [x, y, z = 0] = v;
      if (typeof x !== 'number' || typeof y !== 'number' || typeof z !== 'number')
        return `Point ${String(out.length + 1)} is not numeric.`;
      out.push([x, y, z]);
    }
    return out;
  }
  const out: [number, number, number][] = [];
  const lines = t.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const line = (lines[i] ?? '').trim();
    if (line === '' || line.startsWith('#')) continue;
    const cells = line.split(/[,;\t ]+/).filter((c) => c !== '');
    const nums = cells.map(Number);
    if (nums.some((n) => !Number.isFinite(n))) {
      if (out.length === 0 && i === 0) continue; // header row
      return `Line ${String(i + 1)} is not numeric.`;
    }
    if (nums.length < 2) return `Line ${String(i + 1)} needs at least x and y.`;
    out.push([nums[0] ?? 0, nums[1] ?? 0, nums[2] ?? 0]);
  }
  return out;
}

/** Points in metres, Y up, as the engine's points CSV. */
export function pointsCsv(
  points: readonly (readonly [number, number, number])[],
  units: ImportUnits,
  scale: number,
  axes: ImportAxes,
): string {
  const k = UNIT_M[units] * scale;
  const fmt = (n: number): string => String(Math.round(n * 1e6) / 1e6);
  const rows = points.map(([x, y, z]) =>
    (axes === 'z_up' ? [x * k, z * k, -y * k] : [x * k, y * k, z * k]).map(fmt).join(','),
  );
  return `x,y,z\n${rows.join('\n')}\n`;
}

type Stage =
  | { readonly k: 'pick' }
  | { readonly k: 'options'; readonly name: string; readonly text: string; readonly format: ImportFormat }
  | {
      readonly k: 'review';
      readonly name: string;
      readonly format: ImportFormat;
      readonly data: string;
      readonly ok: boolean;
      readonly report: readonly string[];
    };

const FORMAT_LABELS: Readonly<Record<ImportFormat, string>> = {
  points: 'Point list (CSV / JSON)',
  xlights_xmodel: 'xLights model (.xmodel)',
  xlights_rgb_effects: 'xLights layout (rgbeffects)',
  xlights_networks: 'xLights networks',
};

export function ImportDialog({ open, onClose, file }: ImportDialogProps) {
  const services = useServices();
  const store = useStageStoreApi();
  const fileId = useId();
  const [stage, setStage] = useState<Stage>({ k: 'pick' });
  const [units, setUnits] = useState<ImportUnits>('m');
  const [scale, setScale] = useState(1);
  const [axes, setAxes] = useState<ImportAxes>('y_up');
  const [busy, setBusy] = useState(false);

  const accept = (name: string, text: string): void => {
    const format = detectFormat(name, text);
    if (format === null) {
      services.toasts.push({ severity: 'warn', message: `${name}: unrecognised format. Import a points CSV or JSON.` });
      return;
    }
    setStage({ k: 'options', name, text, format });
  };
  const load = async (f: File): Promise<void> => {
    accept(f.name, await f.text());
  };
  const acceptRef = useRef(accept);
  useEffect(() => {
    acceptRef.current = accept;
  });

  useEffect(() => {
    if (!open || file === undefined) return;
    let live = true;
    void file.text().then((text) => {
      if (live) acceptRef.current(file.name, text);
    });
    return () => {
      live = false;
    };
  }, [open, file]);

  if (!open) return null;

  const close = (): void => {
    setStage({ k: 'pick' });
    onClose();
  };

  const dryRun = async (s: Extract<Stage, { k: 'options' }>): Promise<void> => {
    let data = s.text;
    const report: string[] = [];
    if (s.format === 'points') {
      const pts = parsePoints(s.text);
      if (typeof pts === 'string') {
        setStage({ k: 'review', name: s.name, format: s.format, data: '', ok: false, report: [pts] });
        return;
      }
      data = pointsCsv(pts, units, scale, axes);
      report.push(`${pts.length.toLocaleString('en-US')} points → one point-cloud prop`);
    }
    const client = services.host.connection?.client;
    if (client === undefined) {
      setStage({
        k: 'review',
        name: s.name,
        format: s.format,
        data,
        ok: false,
        report: ['Not connected to the engine.'],
      });
      return;
    }
    setBusy(true);
    try {
      const res = await client.apply({
        commands: [stageCommand({ op: 'import', format: s.format, data })],
        label: `Import ${s.name}`,
        dry_run: true,
      }).result;
      const diags: readonly Diagnostic[] = res.diagnostics ?? [];
      setStage({
        k: 'review',
        name: s.name,
        format: s.format,
        data,
        ok: true,
        report: [...report, ...diags.map((d) => `${d.code}: ${d.message}`)],
      });
    } catch (err) {
      const message = err instanceof LuxRpcError ? err.message : String(err);
      setStage({ k: 'review', name: s.name, format: s.format, data, ok: false, report: [...report, message] });
    } finally {
      setBusy(false);
    }
  };

  const apply = async (s: Extract<Stage, { k: 'review' }>): Promise<void> => {
    const sync = services.host.connection?.sync;
    if (sync === undefined) return;
    setBusy(true);
    try {
      await sync.submit({
        commands: [stageCommand({ op: 'import', format: s.format, data: s.data })],
        label: `Import ${s.name}`,
      });
      emitStageEvent(store, { t: 'frame', what: 'all' });
      close();
    } catch (err) {
      reportFailure(services.toasts, err, 'Import');
    } finally {
      setBusy(false);
    }
  };

  const footer =
    stage.k === 'options' ? (
      <>
        <Button onClick={close}>Cancel</Button>
        <Button disabled={busy} onClick={() => void dryRun(stage)}>
          Check import
        </Button>
      </>
    ) : stage.k === 'review' ? (
      <>
        <Button
          onClick={() => {
            setStage({ k: 'pick' });
          }}
        >
          Back
        </Button>
        <Button disabled={busy || !stage.ok} onClick={() => void apply(stage)}>
          Import
        </Button>
      </>
    ) : (
      <Button onClick={close}>Cancel</Button>
    );

  return (
    <Dialog title="Import to stage" onClose={close} footer={footer} wide>
      {stage.k === 'pick' && (
        <div
          className={css.inspector}
          onDragOver={(e) => {
            e.preventDefault();
          }}
          onDrop={(e) => {
            e.preventDefault();
            const f = e.dataTransfer.files[0];
            if (f !== undefined) void load(f);
          }}
        >
          <p>
            Drop a file here, or choose one. Point lists (CSV or JSON, one x, y, z per row) become a point-cloud prop.
          </p>
          <label htmlFor={fileId} className={css.sectionTitle}>
            File
          </label>
          <input
            id={fileId}
            type="file"
            accept=".csv,.json,.txt,.xmodel,.xml"
            onChange={(e) => {
              const f = e.currentTarget.files?.[0];
              if (f !== undefined) void load(f);
            }}
          />
        </div>
      )}
      {stage.k === 'options' && (
        <div className={css.inspector}>
          <Row label="File">
            <span>{stage.name}</span>
          </Row>
          <Row label="Format">
            <span>{FORMAT_LABELS[stage.format]}</span>
          </Row>
          {stage.format === 'points' ? (
            <>
              <Row label="Units" htmlFor={`${fileId}-units`}>
                <select
                  id={`${fileId}-units`}
                  className={css.select}
                  value={units}
                  onChange={(e) => {
                    setUnits(e.currentTarget.value as ImportUnits);
                  }}
                >
                  <option value="m">Metres</option>
                  <option value="cm">Centimetres</option>
                  <option value="mm">Millimetres</option>
                  <option value="in">Inches</option>
                  <option value="ft">Feet</option>
                </select>
              </Row>
              <Row label="Scale" htmlFor={`${fileId}-scale`}>
                <input
                  id={`${fileId}-scale`}
                  className={css.input}
                  type="number"
                  step="0.1"
                  min="0.001"
                  value={scale}
                  onChange={(e) => {
                    const v = Number(e.currentTarget.value);
                    if (Number.isFinite(v) && v > 0) setScale(v);
                  }}
                />
              </Row>
              <Row label="Up axis" htmlFor={`${fileId}-axes`}>
                <select
                  id={`${fileId}-axes`}
                  className={css.select}
                  value={axes}
                  onChange={(e) => {
                    setAxes(e.currentTarget.value === 'z_up' ? 'z_up' : 'y_up');
                  }}
                >
                  <option value="y_up">Y up</option>
                  <option value="z_up">Z up (CAD)</option>
                </select>
              </Row>
            </>
          ) : (
            <p className={css.muted}>
              xLights files are sent to the engine as they are; it reports what it can import.
            </p>
          )}
        </div>
      )}
      {stage.k === 'review' && (
        <div className={css.inspector} aria-label="Import review">
          <StatusChip state={stage.ok ? 'ok' : 'error'} label={stage.ok ? 'Ready to import' : 'Cannot import'} />
          <ul className={css.list}>
            {stage.report.map((r, i) => (
              <li key={i} className={css.listItem}>
                {r}
              </li>
            ))}
          </ul>
          {stage.ok && <p className={css.muted}>Importing adds one undo entry and frames the new content.</p>}
        </div>
      )}
    </Dialog>
  );
}
