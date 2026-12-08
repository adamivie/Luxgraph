/**
 * One widget per `ParamWidgetKind` (07 §8.7), built from the part A design
 * widgets (`Knob`, `Slider`, `ValueField`, `Toggle`, `SegmentedControl`,
 * `Select`, `Vec3Field`, `ColorChip` + popover, `TagInput`-style text):
 *
 * | Kind | Widget |
 * |---|---|
 * | float | Knob (compact) + ValueField with unit; Shift = fine, Ctrl = coarse |
 * | angle | circular dial (Knob in 360° mode) + ValueField in degrees |
 * | rate | ValueField with Hz / beats display |
 * | int | stepper ValueField |
 * | bool | Toggle |
 * | enum-segmented / enum-select | SegmentedControl (≤ 5) / Select, ⟳ when structural |
 * | color | ColorChip + popover (OKLCh wheel, linear RGBW values, alpha) |
 * | vec / vec-stage | n ValueFields (metres for StageMeters) |
 * | seed | ValueField + reroll button |
 * | selection | query field with live match count (`stage.selection.resolve`) |
 * | text | text field, debounced 400 ms commit |
 *
 * No widget clamps below the descriptor's range and none adds a brightness or
 * strobe limit (user decision, docs/dev/M1c-frontend.md).
 *
 * Owner: panels agent.
 */

import { type ReactElement, useEffect, useId, useRef, useState } from 'react';

import {
  AngleDial,
  Button,
  ColorChip,
  ColorWheel,
  GlassPopover,
  Knob,
  type Rgbw,
  SegmentedControl,
  Select,
  Toggle,
  ValueField,
} from '@/design';
import {
  COLOR_MAX,
  colorSwatch,
  decimalsFor,
  formatNumber,
  type Json,
  normalizeValue,
  type ParamSpec,
  type ParamWidgetKind,
  rerollSeed,
  SEED_MAX,
  type SelectionResolveResult,
  unitLabel,
  VEC_LIMIT,
} from '@/model';
import { LuxRpcError } from '@/net';
import { useEngine } from '@/shell';

import * as css from '../panels/graphPanels.css';

export interface ParamWidgetProps {
  readonly kind: ParamWidgetKind;
  readonly spec: ParamSpec;
  readonly label: string;
  readonly value: Json;
  readonly disabled: boolean;
  readonly onGestureStart: () => void;
  readonly onChange: (value: Json) => void;
  readonly onGestureEnd: (commit: boolean) => void;
  /** Discrete commit (toggles, selects, text). */
  readonly onCommit: (value: Json) => void;
}

/** Text params commit this long after the last keystroke (and on blur / Enter). */
export const TEXT_COMMIT_MS = 400;
/** `stage.selection.resolve` debounce of the selection field. */
export const SELECTION_RESOLVE_MS = 250;

function num(v: Json, fallback: number): number {
  return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
}

function numbers(v: Json, n: number): number[] {
  const arr: readonly Json[] = Array.isArray(v) ? (v as readonly Json[]) : [];
  return Array.from({ length: n }, (_, i) => num(arr[i] ?? null, 0));
}

/** The widget for `props.kind` (exhaustive over `ParamWidgetKind`). */
export function ParamWidget(props: ParamWidgetProps): ReactElement {
  const { kind, spec } = props;
  switch (kind) {
    case 'float':
      return spec.kind === 'float' ? <FloatWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'angle':
      return spec.kind === 'float' ? <AngleWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'rate':
      return spec.kind === 'float' ? <RateWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'int':
      return spec.kind === 'int' ? <IntWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'bool':
      return <BoolWidget {...props} />;
    case 'enum-segmented':
    case 'enum-select':
      return spec.kind === 'enum' ? <EnumWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'color':
      return spec.kind === 'color' ? <ColorWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'vec':
    case 'vec-stage':
      return spec.kind === 'vec' ? <VecWidget {...props} spec={spec} /> : <Mismatch {...props} />;
    case 'seed':
      return <SeedWidget {...props} />;
    case 'selection':
      return <SelectionWidget {...props} />;
    case 'text':
      return <TextWidget {...props} />;
  }
}

/** A kind that does not fit the spec (a descriptor change mid-session): the value as text, read-only. */
function Mismatch({ label, value }: ParamWidgetProps): ReactElement {
  return (
    <span className={css.valueText} aria-label={label}>
      {JSON.stringify(value)}
    </span>
  );
}

type FloatSpec = Extract<ParamSpec, { kind: 'float' }>;
type Narrow<S> = Omit<ParamWidgetProps, 'spec'> & { readonly spec: S };

function FloatWidget({ spec, label, value, disabled, onChange, onGestureStart, onGestureEnd }: Narrow<FloatSpec>) {
  const v = num(value, spec.default);
  const places = decimalsFor(spec.min, spec.max);
  const unit = unitLabel(spec.unit);
  return (
    <div className={css.paramWidget}>
      <Knob
        label={label}
        size="compact"
        hideText
        value={v}
        min={spec.min}
        max={spec.max}
        defaultValue={spec.default}
        bipolar={spec.min < 0 && spec.max > 0}
        disabled={disabled}
        format={(x) => `${formatNumber(x, places)}${unit === '' ? '' : ` ${unit}`}`}
        onGestureStart={onGestureStart}
        onChange={onChange}
        onGestureEnd={onGestureEnd}
      />
      <ValueField
        label={`${label} value`}
        value={v}
        min={spec.min}
        max={spec.max}
        step={(spec.max - spec.min) / 100}
        decimals={places}
        {...(unit === '' ? {} : { unit })}
        disabled={disabled}
        onGestureStart={onGestureStart}
        onChange={onChange}
        onGestureEnd={onGestureEnd}
      />
    </div>
  );
}

function AngleWidget({ spec, label, value, disabled, onChange, onGestureStart, onGestureEnd }: Narrow<FloatSpec>) {
  const v = num(value, spec.default);
  return (
    <div className={css.paramWidget}>
      <AngleDial
        label={label}
        size="compact"
        value={v}
        min={spec.min}
        max={spec.max}
        defaultValue={spec.default}
        disabled={disabled}
        onGestureStart={onGestureStart}
        onChange={onChange}
        onGestureEnd={onGestureEnd}
      />
      <ValueField
        label={`${label} degrees`}
        value={v}
        min={spec.min}
        max={spec.max}
        step={1}
        decimals={1}
        unit="°"
        disabled={disabled}
        onGestureStart={onGestureStart}
        onChange={onChange}
        onGestureEnd={onGestureEnd}
      />
    </div>
  );
}

function RateWidget({ spec, label, value, disabled, onChange, onGestureStart, onGestureEnd }: Narrow<FloatSpec>) {
  const v = num(value, spec.default);
  const unit = unitLabel(spec.unit);
  // Hz params also show the period; beats params show the beat fraction they are.
  const aside =
    spec.unit === 'Hz'
      ? v > 0
        ? `${formatNumber(1 / v, 3)} s`
        : '—'
      : v > 0 && v < 1
        ? `1/${formatNumber(1 / v, 1)}`
        : '';
  return (
    <div className={css.paramWidget}>
      <ValueField
        label={label}
        value={v}
        min={spec.min}
        max={spec.max}
        step={spec.unit === 'Hz' ? 0.1 : 0.25}
        decimals={decimalsFor(spec.min, spec.max)}
        unit={unit}
        disabled={disabled}
        onGestureStart={onGestureStart}
        onChange={onChange}
        onGestureEnd={onGestureEnd}
      />
      {aside !== '' && (
        <span className={css.valueText} aria-hidden="true">
          {aside}
        </span>
      )}
    </div>
  );
}

function IntWidget({
  spec,
  label,
  value,
  disabled,
  onChange,
  onGestureStart,
  onGestureEnd,
}: Narrow<Extract<ParamSpec, { kind: 'int' }>>) {
  return (
    <ValueField
      label={label}
      value={num(value, spec.default)}
      min={spec.min}
      max={spec.max}
      step={1}
      decimals={0}
      disabled={disabled}
      onGestureStart={onGestureStart}
      onChange={(v) => {
        onChange(Math.round(v));
      }}
      onGestureEnd={onGestureEnd}
    />
  );
}

function BoolWidget({ label, value, disabled, onCommit }: ParamWidgetProps) {
  const on = value === true || (typeof value === 'number' && value > 0.5);
  return (
    <Toggle
      size="compact"
      pressed={on}
      aria-label={label}
      disabled={disabled}
      onPressedChange={(p) => {
        onCommit(p);
      }}
    >
      {on ? 'On' : 'Off'}
    </Toggle>
  );
}

function EnumWidget({ kind, spec, label, value, disabled, onCommit }: Narrow<Extract<ParamSpec, { kind: 'enum' }>>) {
  const key = normalizeValue(spec, value);
  const current = typeof key === 'string' ? key : (spec.options[spec.default]?.key ?? null);
  if (kind === 'enum-segmented' && current !== null) {
    return (
      <SegmentedControl
        label={label}
        size="sm"
        value={current}
        options={spec.options.map((o) => ({ value: o.key, label: o.label, disabled }))}
        onChange={(k) => {
          if (!disabled) onCommit(k);
        }}
      />
    );
  }
  return (
    <Select
      label={label}
      value={current}
      searchable={spec.options.length > 12}
      disabled={disabled}
      options={spec.options.map((o) => ({ value: o.key, label: o.label }))}
      onChange={(k) => {
        onCommit(k);
      }}
    />
  );
}

function ColorWidget({
  spec,
  label,
  value,
  disabled,
  onChange,
  onGestureStart,
  onGestureEnd,
}: Narrow<Extract<ParamSpec, { kind: 'color' }>>) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement | null>(null);
  const n = normalizeValue(spec, value);
  const c = numbers(n, 4) as unknown as Rgbw;
  const swatch = colorSwatch(n);
  const gestureOpen = useRef(false);
  return (
    <div className={css.paramWidget}>
      <button
        ref={anchor}
        type="button"
        className={css.swatchButton}
        aria-label={`${label}: ${swatch}${c[3] !== 0 ? `, white ${formatNumber(c[3], 2)}` : ''}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => {
          setOpen(true);
        }}
      >
        <ColorChip color={swatch} size={22} />
        <span className={css.valueText}>{swatch}</span>
      </button>
      <GlassPopover
        open={open}
        anchorRef={anchor}
        label={`${label} colour`}
        onClose={() => {
          if (gestureOpen.current) {
            gestureOpen.current = false;
            onGestureEnd(true);
          }
          setOpen(false);
        }}
      >
        <div className={css.colorPopover}>
          <ColorWheel
            label={label}
            value={c}
            max={COLOR_MAX}
            alpha={spec.alpha}
            disabled={disabled}
            onGestureStart={() => {
              gestureOpen.current = true;
              onGestureStart();
            }}
            onChange={(v) => {
              onChange([v[0], v[1], v[2], v[3]]);
            }}
            onGestureEnd={(commit) => {
              gestureOpen.current = false;
              onGestureEnd(commit);
            }}
          />
        </div>
      </GlassPopover>
    </div>
  );
}

const AXES = ['X', 'Y', 'Z', 'W'] as const;

function VecWidget({
  kind,
  spec,
  label,
  value,
  disabled,
  onChange,
  onGestureStart,
  onGestureEnd,
}: Narrow<Extract<ParamSpec, { kind: 'vec' }>>) {
  const v = numbers(normalizeValue(spec, value), spec.n);
  const unit = kind === 'vec-stage' ? 'm' : unitLabel(spec.unit);
  return (
    <div className={css.vecFields} role="group" aria-label={label}>
      {v.map((x, i) => (
        <ValueField
          key={AXES[i] ?? String(i)}
          label={`${label} ${AXES[i] ?? String(i + 1)}`}
          value={x}
          min={-VEC_LIMIT}
          max={VEC_LIMIT}
          step={0.01}
          decimals={3}
          {...(unit === '' ? {} : { unit })}
          disabled={disabled}
          onGestureStart={onGestureStart}
          onChange={(next) => {
            const out = [...v];
            out[i] = next;
            onChange(out);
          }}
          onGestureEnd={onGestureEnd}
        />
      ))}
    </div>
  );
}

function SeedWidget({ label, value, disabled, onChange, onGestureStart, onGestureEnd, onCommit }: ParamWidgetProps) {
  return (
    <div className={css.paramWidget}>
      <ValueField
        label={label}
        value={num(value, 0)}
        min={0}
        max={SEED_MAX}
        step={1}
        decimals={0}
        disabled={disabled}
        onGestureStart={onGestureStart}
        onChange={(v) => {
          onChange(Math.round(v));
        }}
        onGestureEnd={onGestureEnd}
      />
      <Button
        size="compact"
        iconOnly
        aria-label={`Reroll ${label}`}
        title="Reroll"
        disabled={disabled}
        onClick={() => {
          onCommit(rerollSeed());
        }}
      >
        ⚄
      </Button>
    </div>
  );
}

/** Text that commits after a pause, on blur and on Enter (single-line); Escape reverts. */
function useDebouncedText(value: Json, onCommit: (v: Json) => void) {
  const stored = typeof value === 'string' ? value : '';
  const [draft, setDraft] = useState(stored);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dirty = useRef(false);
  useEffect(() => {
    if (!dirty.current) setDraft(stored);
  }, [stored]);
  useEffect(
    () => () => {
      if (timer.current !== null) clearTimeout(timer.current);
    },
    [],
  );
  const flush = (text: string): void => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
    if (!dirty.current) return;
    dirty.current = false;
    if (text !== stored) onCommit(text);
  };
  return {
    draft,
    edit: (text: string) => {
      dirty.current = true;
      setDraft(text);
      if (timer.current !== null) clearTimeout(timer.current);
      timer.current = setTimeout(() => {
        flush(text);
      }, TEXT_COMMIT_MS);
    },
    flush,
    revert: () => {
      if (timer.current !== null) clearTimeout(timer.current);
      timer.current = null;
      dirty.current = false;
      setDraft(stored);
    },
  };
}

function TextWidget({ label, value, disabled, onCommit }: ParamWidgetProps) {
  const { draft, edit, flush, revert } = useDebouncedText(value, onCommit);
  const multiline = draft.includes('\n') || draft.length > 48;
  const common = {
    className: css.textField,
    'aria-label': label,
    value: draft,
    disabled,
    spellCheck: false,
    onBlur: () => {
      flush(draft);
    },
  } as const;
  return multiline ? (
    <textarea
      {...common}
      rows={Math.min(14, Math.max(3, draft.split('\n').length))}
      onChange={(e) => {
        edit(e.target.value);
      }}
      onKeyDown={(e) => {
        if (e.key === 'Escape') revert();
      }}
    />
  ) : (
    <input
      {...common}
      type="text"
      onChange={(e) => {
        edit(e.target.value);
      }}
      onKeyDown={(e) => {
        if (e.key === 'Enter') flush(draft);
        else if (e.key === 'Escape') revert();
      }}
    />
  );
}

interface Resolve {
  readonly text: string;
  readonly count: number | null;
  readonly error: string | null;
}

function SelectionWidget({ label, value, disabled, onCommit }: ParamWidgetProps) {
  const { draft, edit, flush, revert } = useDebouncedText(value, onCommit);
  const { connection } = useEngine();
  const countId = useId();
  const [resolved, setResolved] = useState<Resolve | null>(null);
  useEffect(() => {
    const client = connection?.client;
    if (client === undefined || draft.trim() === '') return;
    let live = true;
    const t = setTimeout(() => {
      client.request('stage.selection.resolve', { text: draft, ranges_limit: 0 }).then(
        (raw) => {
          if (!live) return;
          const res = raw as SelectionResolveResult;
          if ('count' in res) setResolved({ text: draft, count: res.count, error: null });
          else setResolved({ text: draft, count: null, error: res.error.message });
        },
        (err: unknown) => {
          if (!live) return;
          const unsupported = err instanceof LuxRpcError && err.code === -32601;
          setResolved(unsupported ? null : { text: draft, count: null, error: 'Could not resolve the selection.' });
        },
      );
    }, SELECTION_RESOLVE_MS);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [draft, connection]);
  const current = resolved?.text === draft ? resolved : null;
  const status =
    draft.trim() === ''
      ? 'empty: nothing selected'
      : current === null
        ? ''
        : (current.error ?? `${String(current.count ?? 0)} px`);
  return (
    <div className={css.paramWidget}>
      <input
        className={css.textField}
        type="text"
        aria-label={label}
        aria-describedby={countId}
        aria-invalid={(current?.error ?? null) !== null || undefined}
        value={draft}
        disabled={disabled}
        spellCheck={false}
        onChange={(e) => {
          edit(e.target.value);
        }}
        onBlur={() => {
          flush(draft);
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter') flush(draft);
          else if (e.key === 'Escape') revert();
        }}
      />
      <span id={countId} className={css.valueText} aria-live="polite">
        {status}
      </span>
    </div>
  );
}
