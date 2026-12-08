/**
 * Prop inspector (07 §9.3): model-specific forms for every M1 model (node
 * counts, strings/strands editor, start corner + wiring picture, hidden-node
 * ranges with "pick on stage", colour model, lights per node, bulb preview
 * size, tags, buffer style with live buffer-map preview, notes, lock); the
 * prop-first patch line "Output: Falcon F16 › Port 3 › Auto (U3.1 → U6.6)"
 * with a port picker (09 C.4). Geometry edits stream as gestures; topology
 * edits commit once. Multi-selection edits common fields in one envelope.
 *
 * Owner: stage agent.
 */

import { type ReactNode, useMemo } from 'react';

import { Button } from '@/design';
import {
  type BufferStyle,
  type ColorModel,
  defaultModel,
  type Json,
  MODEL_FIELDS,
  MODEL_GLYPHS,
  MODEL_LABELS,
  type ModelField,
  modelNodeCount,
  type NodeRangeSet,
  portLabel,
  type Prop,
  PROP_MODEL_TYPES,
  type PropModelType,
  stageSet,
  type StageDoc,
  tagIndex,
  type Transform3,
  type Vec3,
} from '@/model';
import { type SelRef, useServices } from '@/shell';

import {
  CheckRow,
  CommitInput,
  NumberRow,
  Row,
  Section,
  SelectRow,
  splitCamel,
  TagsRow,
  TextRow,
  Vec3Row,
} from './controls';
import { BufferMapView } from './BufferMapView';
import * as css from './stage.css';
import { useStageDoc, useStageUi } from './stageContext';
import { applyStage, esc, setStage, setTransforms, type StageGesture, writeStage } from './stageEdits';
import { selectedProps } from './stageStore';
import { WiringOverlay } from './WiringOverlay';
import { eulerToQuat, quatToEuler } from './xform';

export interface PropInspectorProps {
  readonly selection: SelRef;
}

/** Reads `a/b/c` inside a JSON value. */
function getIn(v: unknown, key: string): unknown {
  let cur = v;
  for (const seg of key.split('/')) {
    if (typeof cur !== 'object' || cur === null) return undefined;
    cur = (cur as Record<string, unknown>)[seg];
  }
  return cur;
}

/** `[{0,10},{20,30}]` → `1–10, 21–30` (1-based inclusive, as installers count). */
export function formatRanges(set: NodeRangeSet): string {
  return set
    .map((r) => (r.end - r.start === 1 ? String(r.start + 1) : `${String(r.start + 1)}-${String(r.end)}`))
    .join(', ');
}

/** Inverse of {@link formatRanges}; `null` on malformed text. Ranges are sorted and merged. */
export function parseRanges(text: string): NodeRangeSet | null {
  const t = text.trim();
  if (t === '') return [];
  const out: { start: number; end: number }[] = [];
  for (const part of t.split(/[,;\s]+/).filter((p) => p !== '')) {
    const m = /^(\d+)(?:\s*[-–]\s*(\d+))?$/.exec(part);
    if (m === null) return null;
    const a = Number(m[1]);
    const b = m[2] === undefined ? a : Number(m[2]);
    if (a < 1 || b < a) return null;
    out.push({ start: a - 1, end: b });
  }
  out.sort((x, y) => x.start - y.start);
  const merged: { start: number; end: number }[] = [];
  for (const r of out) {
    const last = merged[merged.length - 1];
    if (last !== undefined && r.start <= last.end) last.end = Math.max(last.end, r.end);
    else merged.push({ ...r });
  }
  return merged;
}

function numbersText(v: unknown): string {
  return Array.isArray(v) ? v.map((x) => String(x)).join(', ') : '';
}

function parseNumbers(text: string, integer: boolean): number[] | null {
  const parts = text.split(/[,;\s]+/).filter((p) => p !== '');
  const out = parts.map(Number);
  if (out.some((n) => !Number.isFinite(n) || (integer && !Number.isInteger(n)))) return null;
  return out;
}

/** The patch line (09 C.4): where this prop's strings are wired. */
function patchLine(doc: StageDoc, prop: string): string {
  const hits: string[] = [];
  for (const cid of doc.controller_order.length > 0 ? doc.controller_order : Object.keys(doc.controllers)) {
    const c = doc.controllers[cid];
    if (c === undefined) continue;
    for (const port of c.ports)
      for (const run of port.runs)
        if ('String' in run && 'Prop' in run.String.emitter && run.String.emitter.Prop === prop) {
          const start = run.String.start;
          const addr =
            start === undefined || start.kind === 'auto'
              ? 'Auto'
              : `U${String(start.universe)}.${String(start.channel)}`;
          hits.push(`${c.name} › ${portLabel(port.index)} › ${addr}`);
        }
  }
  return hits.length === 0 ? 'Not patched' : hits.join('; ');
}

type ColorKind = 'Rgb' | 'Rgbw' | 'Single';

function colorKind(c: ColorModel): ColorKind {
  if (c === 'Rgb') return 'Rgb';
  return 'Rgbw' in c ? 'Rgbw' : 'Single';
}

function colorModelOf(kind: ColorKind): ColorModel {
  if (kind === 'Rgb') return 'Rgb';
  if (kind === 'Rgbw') return { Rgbw: { white: { cct_k: 4000, xy: null } } };
  return { Single: { color: [1, 1, 1] } };
}

const BUFFER_BASES = ['native', 'front', 'top', 'side', 'single'] as const;
const BUFFER_TRANSFORMS = ['none', 'rotate90', 'rotate180', 'rotate270', 'flip_h', 'flip_v'] as const;

export function PropInspector({ selection }: PropInspectorProps) {
  const doc = useStageDoc();
  const sel = useStageUi((s) => s.selection);
  const prop = doc.props[selection.id];
  if (prop === undefined)
    return (
      <div className={css.inspector}>
        <p className={css.muted}>This prop no longer exists.</p>
      </div>
    );
  const multi = selectedProps(sel);
  const props =
    multi.length > 1 && multi.includes(prop.id)
      ? multi.map((id) => doc.props[id]).filter((p): p is Prop => p !== undefined)
      : [prop];
  return props.length > 1 ? (
    <MultiPropInspector props={props} doc={doc} />
  ) : (
    <SinglePropInspector prop={prop} doc={doc} />
  );
}

function Header({ glyph, title, meta }: { readonly glyph: string; readonly title: ReactNode; readonly meta: string }) {
  return (
    <div className={css.inspectorHead}>
      <span className={css.inspectorGlyph} aria-hidden>
        {glyph}
      </span>
      <div style={{ minWidth: 0, flex: '1 1 auto' }}>
        {title}
        <div className={css.muted}>{meta}</div>
      </div>
    </div>
  );
}

function SinglePropInspector({ prop, doc }: { readonly prop: Prop; readonly doc: StageDoc }) {
  const services = useServices();
  const base = `/stage/props/${esc(prop.id)}`;
  const nodes = modelNodeCount(prop.model);
  const tags = useMemo(() => [...tagIndex(doc).keys()], [doc]);
  const locked = prop.locked;
  const set = (key: string, value: Json, label: string): void => {
    void setStage(services, `${base}/${key}`, value, label);
  };
  const t = prop.transform;
  const sendTransform = (next: Transform3, gesture: StageGesture | null): void => {
    void setTransforms(services, [prop.id], [next], `Transform ${prop.name}`, gesture?.group);
  };
  return (
    <div className={css.inspector} aria-label={`Prop ${prop.name}`}>
      <Header
        glyph={MODEL_GLYPHS[prop.model.type]}
        title={
          <CommitInput
            label="Prop name"
            value={prop.name}
            disabled={locked}
            onCommit={(v) => {
              if (v.trim() !== '') set('name', v.trim(), 'Rename prop');
            }}
          />
        }
        meta={`${MODEL_LABELS[prop.model.type]} · ${nodes === null ? '—' : nodes.toLocaleString('en-US')} nodes${locked ? ' · locked' : ''}`}
      />

      <Section title="Output">
        <p className={css.muted} aria-label="Patch line">
          Output: {patchLine(doc, prop.id)}
        </p>
      </Section>

      <Section title="Transform">
        <Vec3Row
          label="Position"
          value={t.translation}
          unit="m"
          decimals={3}
          disabled={locked}
          send={(v, g) => {
            sendTransform({ ...t, translation: v }, g);
          }}
        />
        <Vec3Row
          label="Rotation"
          value={quatToEuler(t.rotation)}
          step={1}
          unit="°"
          decimals={1}
          disabled={locked}
          send={(v, g) => {
            sendTransform({ ...t, rotation: eulerToQuat(v) }, g);
          }}
        />
        <Vec3Row
          label="Scale"
          value={t.scale}
          decimals={3}
          disabled={locked}
          send={(v, g) => {
            sendTransform({ ...t, scale: v.map((x) => (x === 0 ? 0.001 : x)) as unknown as Vec3 }, g);
          }}
        />
      </Section>

      <Section title="Model">
        <SelectRow<PropModelType>
          label="Type"
          value={prop.model.type}
          disabled={locked}
          options={PROP_MODEL_TYPES.map((m) => ({ value: m, label: MODEL_LABELS[m] }))}
          onChange={(type) => {
            void applyStage(services, [{ op: 'set_model', prop: prop.id, model: defaultModel(type) }], 'Change model', {
              predict: (d) => {
                writeStage(d, `${base}/model`, defaultModel(type));
              },
            });
          }}
        />
        {MODEL_FIELDS[prop.model.type].map((f) => (
          <ModelFieldRow key={f.key} field={f} model={prop.model} base={`${base}/model`} disabled={locked} />
        ))}
      </Section>

      <Section title="Pixels">
        <SelectRow<ColorKind>
          label="Colour model"
          value={colorKind(prop.color_model)}
          disabled={locked}
          options={[
            { value: 'Rgb', label: 'RGB' },
            { value: 'Rgbw', label: 'RGBW' },
            { value: 'Single', label: 'Single colour' },
          ]}
          onChange={(k) => {
            set('color_model', colorModelOf(k) as Json, 'Colour model');
          }}
        />
        <NumberRow
          label="Lights per node"
          value={prop.lights_per_node}
          min={1}
          max={64}
          step={1}
          decimals={0}
          disabled={locked}
          send={(v, g) => {
            void setStage(services, `${base}/lights_per_node`, Math.round(v), 'Lights per node', g?.group);
          }}
        />
        <CheckRow
          label="Reverse"
          checked={prop.reverse}
          disabled={locked}
          onChange={(v) => {
            set('reverse', v, v ? 'Reverse prop' : 'Unreverse prop');
          }}
        />
        <TextRow
          label="Hidden nodes"
          value={formatRanges(prop.hidden_nodes)}
          placeholder="e.g. 1-10, 25"
          disabled={locked}
          onCommit={(text) => {
            const hidden = parseRanges(text);
            if (hidden === null) {
              services.toasts.push({ severity: 'warn', message: 'Hidden nodes: use ranges like "1-10, 25".' });
              return;
            }
            void applyStage(services, [{ op: 'set_hidden_nodes', prop: prop.id, hidden }], 'Hidden nodes');
          }}
        />
      </Section>

      <BufferStyleSection
        preview={<BufferMapView target={{ prop: prop.id }} version={{ model: prop.model, style: prop.buffer_style }} />}
        style={prop.buffer_style}
        disabled={locked}
        onChange={(s) => {
          set('buffer_style', s as Json, 'Buffer style');
        }}
      />

      <Section title="Wiring">
        <WiringOverlay prop={prop.id} />
      </Section>

      <Section title="Organise">
        <TagsRow
          tags={prop.tags}
          suggestions={tags}
          onChange={(next) => {
            void applyStage(services, [{ op: 'set_tags', target: { kind: 'prop', id: prop.id }, tags: next }], 'Tags');
          }}
        />
        <CheckRow
          label="Enabled"
          checked={prop.enabled}
          onChange={(v) => {
            set('enabled', v, v ? 'Enable prop' : 'Disable prop');
          }}
        />
        <CheckRow
          label="Locked"
          checked={prop.locked}
          onChange={(v) => {
            set('locked', v, v ? 'Lock prop' : 'Unlock prop');
          }}
        />
        <TextRow
          label="Notes"
          multiline
          value={prop.notes}
          onCommit={(v) => {
            set('notes', v, 'Notes');
          }}
        />
      </Section>
    </div>
  );
}

function BufferStyleSection({
  preview,
  style,
  disabled,
  onChange,
}: {
  /** The B5 buffer preview, above the style controls. */
  readonly preview: ReactNode;
  readonly style: BufferStyle | null;
  readonly disabled: boolean;
  readonly onChange: (s: BufferStyle | null) => void;
}) {
  const s: BufferStyle = style ?? { base: 'native', transform: 'none', cell: { kind: 'auto' } };
  return (
    <Section title="Buffer style">
      {preview}
      <CheckRow
        label="Custom style"
        checked={style !== null}
        disabled={disabled}
        onChange={(v) => {
          onChange(v ? s : null);
        }}
      />
      {style !== null && (
        <>
          <SelectRow
            label="Base"
            value={s.base}
            options={BUFFER_BASES}
            disabled={disabled}
            onChange={(base) => {
              onChange({ ...s, base });
            }}
          />
          <SelectRow
            label="Transform"
            value={s.transform}
            options={BUFFER_TRANSFORMS}
            disabled={disabled}
            onChange={(transform) => {
              onChange({ ...s, transform });
            }}
          />
          <SelectRow
            label="Cell size"
            value={s.cell.kind}
            options={['auto', 'metres', 'grid'] as const}
            disabled={disabled}
            onChange={(kind) => {
              onChange({
                ...s,
                cell: kind === 'auto' ? { kind } : kind === 'metres' ? { kind, m: 0.05 } : { kind, w: 32, h: 16 },
              });
            }}
          />
        </>
      )}
    </Section>
  );
}

function ModelFieldRow({
  field,
  model,
  base,
  disabled,
}: {
  readonly field: ModelField;
  readonly model: Prop['model'];
  readonly base: string;
  readonly disabled: boolean;
}) {
  const services = useServices();
  const path = `${base}/${field.key}`;
  const value = getIn(model, field.key);
  const label = field.label;
  const k = field.kind;
  switch (k.k) {
    case 'int':
    case 'float': {
      if (typeof value !== 'number') return null;
      const unit =
        k.k === 'float' ? ({ m: 'm', deg: '°', ratio: undefined, count: undefined } as const)[k.unit] : undefined;
      return (
        <NumberRow
          label={label}
          value={value}
          min={k.min}
          max={k.max}
          step={k.k === 'int' ? 1 : k.step}
          decimals={k.k === 'int' ? 0 : k.unit === 'deg' ? 1 : 3}
          {...(unit === undefined ? {} : { unit })}
          disabled={disabled}
          send={(v, g) => {
            void setStage(services, path, k.k === 'int' ? Math.round(v) : v, label, g?.group);
          }}
        />
      );
    }
    case 'enum':
      return (
        <SelectRow
          label={label}
          value={typeof value === 'string' ? value : (k.options[0] ?? '')}
          options={k.options}
          disabled={disabled}
          onChange={(v) => {
            void setStage(services, path, v, label);
          }}
        />
      );
    case 'bool':
      return (
        <CheckRow
          label={label}
          checked={value === true}
          disabled={disabled}
          onChange={(v) => {
            void setStage(services, path, v, label);
          }}
        />
      );
    case 'intList':
    case 'floatList':
      return (
        <TextRow
          label={label}
          value={numbersText(value)}
          disabled={disabled}
          onCommit={(text) => {
            const n = parseNumbers(text, k.k === 'intList');
            if (n === null || n.length === 0) {
              services.toasts.push({ severity: 'warn', message: `${label}: enter numbers separated by commas.` });
              return;
            }
            void setStage(services, path, n, label);
          }}
        />
      );
    case 'vec2': {
      const v = Array.isArray(value) ? (value as number[]) : null;
      // The W and H fields are rows of their own under the set/derived switch: nested inside
      // one row they overflow the inspector column.
      return (
        <>
          {k.nullable && (
            <Row label={label}>
              <input
                type="checkbox"
                className={css.checkbox}
                aria-label={`${label} set`}
                checked={v !== null}
                disabled={disabled}
                onChange={(e) => {
                  void setStage(services, path, e.currentTarget.checked ? [1, 1] : null, label);
                }}
              />
              <span className={css.muted}>{v === null ? 'Derived' : 'Set'}</span>
            </Row>
          )}
          {v !== null && <Vec2Fields label={label} value={[v[0] ?? 0, v[1] ?? 0]} path={path} disabled={disabled} />}
        </>
      );
    }
    case 'vec3': {
      const v = Array.isArray(value) ? (value as number[]) : [0, 0, 0];
      return (
        <Vec3Row
          label={label}
          value={[v[0] ?? 0, v[1] ?? 0, v[2] ?? 0]}
          unit="m"
          decimals={3}
          disabled={disabled}
          send={(next, g) => {
            void setStage(services, path, next, label, g?.group);
          }}
        />
      );
    }
    case 'nodeAssignment':
      return <NodeAssignmentRow value={value} path={path} disabled={disabled} />;
    case 'ringNodes':
      return <RingNodesRow value={value} path={path} disabled={disabled} />;
    case 'vertices': {
      const n = Array.isArray(value) ? value.length : 0;
      return (
        <Row label={label}>
          <span className={css.muted}>{n} vertices · draw with the polyline tool (D)</span>
        </Row>
      );
    }
    case 'summary':
      return (
        <Row label={label}>
          <span className={css.muted}>{summaryText(value)}</span>
        </Row>
      );
  }
}

function summaryText(v: unknown): string {
  if (typeof v === 'string') return v;
  if (Array.isArray(v)) return `${String(v.length)} entries`;
  if (typeof v === 'object' && v !== null) {
    const entry: [string, unknown] = Object.entries(v as Record<string, unknown>)[0] ?? ['', null];
    const [key, inner] = entry;
    return Array.isArray(inner) ? `${splitCamel(key)} · ${String(inner.length)} entries` : splitCamel(key);
  }
  return '—';
}

function Vec2Fields({
  label,
  value,
  path,
  disabled,
}: {
  readonly label: string;
  readonly value: readonly [number, number];
  readonly path: string;
  readonly disabled: boolean;
}) {
  const services = useServices();
  return (
    <>
      {(['W', 'H'] as const).map((a, i) => (
        <NumberRow
          key={a}
          label={`${label} ${a}`}
          value={value[i] ?? 0}
          min={0.001}
          max={1000}
          step={0.01}
          unit="m"
          decimals={3}
          disabled={disabled}
          send={(v, g) => {
            const next = [value[0], value[1]];
            next[i] = v;
            void setStage(services, path, next, label, g?.group);
          }}
        />
      ))}
    </>
  );
}

function NodeAssignmentRow({
  value,
  path,
  disabled,
}: {
  readonly value: unknown;
  readonly path: string;
  readonly disabled: boolean;
}) {
  const services = useServices();
  const v = (typeof value === 'object' && value !== null ? value : {}) as Record<
    string,
    Record<string, unknown> | undefined
  >;
  const kind = 'Total' in v ? 'Total' : 'PerSegment' in v ? 'PerSegment' : 'Pitch';
  const total = typeof v['Total']?.['nodes'] === 'number' ? v['Total']['nodes'] : 50;
  const pitch = typeof v['Pitch']?.['pitch_m'] === 'number' ? v['Pitch']['pitch_m'] : 0.033;
  const per = v['PerSegment']?.['nodes'];
  return (
    <>
      <SelectRow
        label="Node assignment"
        value={kind}
        options={[
          { value: 'Total', label: 'Total count' },
          { value: 'PerSegment', label: 'Per segment' },
          { value: 'Pitch', label: 'Pitch' },
        ]}
        disabled={disabled}
        onChange={(k) => {
          const next =
            k === 'Total'
              ? { Total: { nodes: total } }
              : k === 'Pitch'
                ? { Pitch: { pitch_m: pitch } }
                : { PerSegment: { nodes: [total] } };
          void setStage(services, path, next, 'Node assignment');
        }}
      />
      {kind === 'Total' && (
        <NumberRow
          label="Nodes"
          value={total}
          min={1}
          max={1_000_000}
          decimals={0}
          disabled={disabled}
          send={(n, g) => {
            void setStage(services, path, { Total: { nodes: Math.round(n) } }, 'Nodes', g?.group);
          }}
        />
      )}
      {kind === 'Pitch' && (
        <NumberRow
          label="Pitch"
          value={pitch}
          min={0.001}
          max={10}
          step={0.001}
          unit="m"
          decimals={3}
          disabled={disabled}
          send={(n, g) => {
            void setStage(services, path, { Pitch: { pitch_m: n } }, 'Pitch', g?.group);
          }}
        />
      )}
      {kind === 'PerSegment' && (
        <TextRow
          label="Nodes per segment"
          value={numbersText(per)}
          disabled={disabled}
          onCommit={(text) => {
            const n = parseNumbers(text, true);
            if (n !== null && n.length > 0)
              void setStage(services, path, { PerSegment: { nodes: n } }, 'Nodes per segment');
          }}
        />
      )}
    </>
  );
}

function RingNodesRow({
  value,
  path,
  disabled,
}: {
  readonly value: unknown;
  readonly path: string;
  readonly disabled: boolean;
}) {
  const services = useServices();
  const v = (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;
  const constant = typeof v['Constant'] === 'number' ? v['Constant'] : null;
  return (
    <>
      <SelectRow
        label="Ring nodes"
        value={constant === null ? 'PerRing' : 'Constant'}
        options={[
          { value: 'Constant', label: 'Same on every ring' },
          { value: 'PerRing', label: 'Per ring' },
        ]}
        disabled={disabled}
        onChange={(k) => {
          void setStage(services, path, k === 'Constant' ? { Constant: 24 } : { PerRing: [24] }, 'Ring nodes');
        }}
      />
      {constant !== null ? (
        <NumberRow
          label="Nodes per ring"
          value={constant}
          min={1}
          max={100_000}
          decimals={0}
          disabled={disabled}
          send={(n, g) => {
            void setStage(services, path, { Constant: Math.round(n) }, 'Nodes per ring', g?.group);
          }}
        />
      ) : (
        <TextRow
          label="Nodes per ring"
          value={numbersText(v['PerRing'])}
          disabled={disabled}
          onCommit={(text) => {
            const n = parseNumbers(text, true);
            if (n !== null && n.length > 0) void setStage(services, path, { PerRing: n }, 'Nodes per ring');
          }}
        />
      )}
    </>
  );
}

/** Common fields of several props, edited in one envelope (one undo entry). */
function MultiPropInspector({ props, doc }: { readonly props: readonly Prop[]; readonly doc: StageDoc }) {
  const services = useServices();
  const tags = useMemo(() => [...tagIndex(doc).keys()], [doc]);
  const all = (f: (p: Prop) => boolean): boolean => props.every(f);
  const some = (f: (p: Prop) => boolean): boolean => props.some(f);
  const setAll = (key: string, value: Json, label: string): void => {
    const paths = props.map((p) => `/stage/props/${esc(p.id)}/${key}`);
    void applyStage(
      services,
      paths.map((p) => stageSet(p, value)),
      label,
    );
  };
  const commonTags = props.reduce<readonly string[]>(
    (acc, p, i) => (i === 0 ? p.tags : acc.filter((t) => p.tags.includes(t))),
    [],
  );
  const types = new Set(props.map((p) => p.model.type));
  const total = props.reduce((n, p) => n + (modelNodeCount(p.model) ?? 0), 0);
  return (
    <div className={css.inspector} aria-label={`${String(props.length)} props`}>
      <Header
        glyph="▦"
        title={<strong>{props.length} props</strong>}
        meta={`${[...types].map((t) => MODEL_LABELS[t]).join(', ')} · ${total.toLocaleString('en-US')} nodes`}
      />
      <Section title="Common">
        <CheckRow
          label="Enabled"
          checked={all((p) => p.enabled)}
          mixed={some((p) => p.enabled) && !all((p) => p.enabled)}
          onChange={(v) => {
            setAll('enabled', v, v ? 'Enable props' : 'Disable props');
          }}
        />
        <CheckRow
          label="Locked"
          checked={all((p) => p.locked)}
          mixed={some((p) => p.locked) && !all((p) => p.locked)}
          onChange={(v) => {
            setAll('locked', v, v ? 'Lock props' : 'Unlock props');
          }}
        />
        <CheckRow
          label="Reverse"
          checked={all((p) => p.reverse)}
          mixed={some((p) => p.reverse) && !all((p) => p.reverse)}
          onChange={(v) => {
            setAll('reverse', v, 'Reverse props');
          }}
        />
        <SelectRow<ColorKind | 'mixed'>
          label="Colour model"
          value={
            new Set(props.map((p) => colorKind(p.color_model))).size === 1
              ? colorKind(props[0]?.color_model ?? 'Rgb')
              : 'mixed'
          }
          options={[
            ...(new Set(props.map((p) => colorKind(p.color_model))).size === 1
              ? []
              : [{ value: 'mixed' as const, label: 'Mixed' }]),
            { value: 'Rgb', label: 'RGB' },
            { value: 'Rgbw', label: 'RGBW' },
            { value: 'Single', label: 'Single colour' },
          ]}
          onChange={(k) => {
            if (k !== 'mixed') setAll('color_model', colorModelOf(k) as Json, 'Colour model');
          }}
        />
        <TagsRow
          label="Common tags"
          tags={commonTags}
          suggestions={tags}
          onChange={(next) => {
            const removed = commonTags.filter((t) => !next.includes(t));
            const added = next.filter((t) => !commonTags.includes(t));
            void applyStage(
              services,
              props.map((p) => ({
                op: 'set_tags' as const,
                target: { kind: 'prop' as const, id: p.id },
                tags: [...p.tags.filter((t) => !removed.includes(t)), ...added.filter((t) => !p.tags.includes(t))],
              })),
              'Tags',
            );
          }}
        />
      </Section>
      <Section title="Arrange">
        <div className={css.actions}>
          {(['left', 'center_x', 'right', 'bottom', 'distribute_x'] as const).map((mode) => (
            <Button
              key={mode}
              size="compact"
              onClick={() => {
                void applyStage(services, [{ op: 'align', props: props.map((p) => p.id), mode }], 'Align');
              }}
            >
              {splitCamel(mode)}
            </Button>
          ))}
        </div>
      </Section>
    </div>
  );
}
