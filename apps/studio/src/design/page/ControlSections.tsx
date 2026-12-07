import { useState } from 'react';

import { GlassPanel } from '../glass/GlassPanel';
import { tokens } from '../tokens';
import { Button, HoldButton, Toggle } from '../widgets/Button';
import { ClipSlot, type ClipSlotProps } from '../widgets/ClipSlot';
import { Fader } from '../widgets/Fader';
import { Knob } from '../widgets/Knob';
import { Meter } from '../widgets/Meter';
import { type DemoState } from '../widgets/types';
import { ValueField } from '../widgets/ValueField';
import { GlowChip } from '../glow/GlowChip';
import * as css from './page.css';
import { type SyntheticEngine } from './synthetic';

const C = tokens.color.content;
const pct = (v: number): string => `${String(Math.round(v * 100))} %`;

interface Cell<P> {
  readonly label: string;
  readonly props: P;
}

/** VD-3 pad matrix: every clip slot state, plus hover/pressed/focus/disabled of a stopped clip. */
export function PadsSection({ engine }: { readonly engine: SyntheticEngine }) {
  const [launched, setLaunched] = useState(0);
  const cells: Cell<ClipSlotProps>[] = [
    { label: 'empty', props: { state: 'empty' } },
    { label: 'empty · stop', props: { state: 'empty', hasStop: true } },
    { label: 'stopped', props: { state: 'stopped', name: 'Rainbow sweep', color: C[0], meta: '1 bar' } },
    {
      label: 'queued',
      props: { state: 'queued', name: 'Kick chase', color: C[2], countdown: '1.0', beatNow: engine.beatNow },
    },
    {
      label: 'playing',
      props: {
        state: 'playing',
        name: 'Sparkle field',
        color: C[10],
        progress: 0.62,
        liveGlow: engine.glow(C[10], playing),
      },
    },
    { label: 'recording', props: { state: 'recording', name: 'Take 3', color: C[18] } },
    { label: 'hover', props: { state: 'stopped', name: 'Plasma', color: C[14], demoState: 'hover' } },
    { label: 'pressed', props: { state: 'stopped', name: 'Plasma', color: C[14], demoState: 'pressed' } },
    { label: 'focus', props: { state: 'stopped', name: 'Plasma', color: C[14], demoState: 'focus' } },
    { label: 'disabled', props: { state: 'stopped', name: 'Strobe hits', color: C[21], disabled: true } },
    { label: 'stopping', props: { state: 'stopping', name: 'Fire', color: C[1], beatNow: engine.beatNow } },
    { label: 'error', props: { state: 'stopped', name: 'Broken graph', color: C[7], error: true } },
  ];
  return (
    <GlassPanel
      id="ds-pads"
      title="Clip pads"
      actions={<span className={css.note}>launch on press · sinks 2 px · glow = live data · launched {launched}</span>}
    >
      <div className={css.matrix.pads} data-testid="pad-matrix">
        {cells.map((c) => (
          <div key={c.label} className={css.padCell} data-cell={c.label}>
            <ClipSlot
              {...c.props}
              onLaunch={() => {
                setLaunched((n) => n + 1);
              }}
            />
            <span className={css.cellLabel}>{c.label}</span>
          </div>
        ))}
      </div>
    </GlassPanel>
  );
}

function playing(mean: number): number {
  return tokens.glow.level.playing * Math.min(1, Math.max(0.3, mean * 2));
}

const KNOB_DEMOS = [
  { label: 'Speed', color: C[11], format: (v: number) => `${(0.25 + v * 3.75).toFixed(2)}×` },
  { label: 'Hue shift', color: C[16], format: (v: number) => `${String(Math.round(v * 360))}°` },
  { label: 'Size', color: C[6], format: pct },
] as const;

/** Knobs: interactive trio (prototype) and the VD-3 state matrix. */
export function KnobsSection() {
  const [values, setValues] = useState([0.62, 0.3, 0.8]);
  const states: { label: string; demo?: DemoState; extra?: Partial<Parameters<typeof Knob>[0]> }[] = [
    { label: 'idle' },
    { label: 'hover', demo: 'hover' },
    { label: 'pressed', demo: 'pressed' },
    { label: 'focus', demo: 'focus' },
    { label: 'disabled', extra: { disabled: true } },
    { label: 'live override', extra: { liveOverride: true } },
    { label: 'mapped', extra: { mapped: true } },
    { label: 'automated', extra: { automated: true } },
    { label: 'bipolar', extra: { bipolar: true, value: 0.35 } },
    { label: 'compact', extra: { size: 'compact' } },
  ];
  return (
    <GlassPanel
      id="ds-knobs"
      title="Knobs"
      actions={<span className={css.note}>drag · wheel · ⇧ fine · double-click resets</span>}
    >
      <div className={css.stack}>
        <div className={css.matrix.faders}>
          {KNOB_DEMOS.map((k, i) => (
            <Knob
              key={k.label}
              size="large"
              label={k.label}
              color={k.color}
              value={values[i] ?? 0}
              defaultValue={0.5}
              format={k.format}
              onChange={(v) => {
                setValues((prev) => prev.map((p, j) => (j === i ? v : p)));
              }}
            />
          ))}
        </div>
        <hr className={css.divider} />
        <div className={css.matrix.knobs} data-testid="knob-matrix">
          {states.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <Knob
                label={s.label}
                value={0.62}
                color={C[11]}
                format={pct}
                onChange={() => undefined}
                hideText
                {...(s.demo === undefined ? {} : { demoState: s.demo })}
                {...s.extra}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}

const FADER_DEMOS = [
  { label: 'Roof', color: C[0] },
  { label: 'Matrix', color: C[10] },
  { label: 'FX bus', color: C[14] },
  { label: 'Master', color: C[21] },
] as const;

/** Faders: interactive strips with their track chips (prototype) and the VD-3 states. */
export function FadersSection({ engine }: { readonly engine: SyntheticEngine }) {
  const [values, setValues] = useState([0.85, 0.6, 0.4, 1]);
  const states: { label: string; demo?: DemoState; extra?: Partial<Parameters<typeof Fader>[0]> }[] = [
    { label: 'hover', demo: 'hover' },
    { label: 'pressed', demo: 'pressed' },
    { label: 'focus', demo: 'focus' },
    { label: 'disabled', extra: { disabled: true } },
    { label: 'ghost', extra: { ghostValue: 0.35 } },
  ];
  return (
    <GlassPanel id="ds-faders" title="Faders" actions={<span className={css.note}>fill = live meter</span>}>
      <div className={css.stack}>
        <div className={css.matrix.faders}>
          {FADER_DEMOS.map((f, i) => (
            <div key={f.label} className={css.cell}>
              <Fader
                label={f.label}
                color={f.color}
                value={values[i] ?? 0}
                defaultValue={0.75}
                format={pct}
                meter={i === 1 ? engine.glow(f.color) : null}
                onChange={(v) => {
                  setValues((prev) => prev.map((p, j) => (j === i ? v : p)));
                }}
              />
              <GlowChip color={f.color} intensity={0.3 + 0.6 * (values[i] ?? 0)} size={14} />
            </div>
          ))}
        </div>
        <hr className={css.divider} />
        <div className={css.rowTop} data-testid="fader-matrix">
          {states.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <Fader
                label={s.label}
                value={0.7}
                length={96}
                color={C[11]}
                format={pct}
                onChange={() => undefined}
                hideText
                {...(s.demo === undefined ? {} : { demoState: s.demo })}
                {...s.extra}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
          <div className={css.cell} data-cell="horizontal">
            <Fader
              label="Crossfade"
              orientation="horizontal"
              length={160}
              value={0.5}
              format={pct}
              onChange={() => undefined}
              hideText
            />
            <span className={css.cellLabel}>horizontal</span>
          </div>
        </div>
      </div>
    </GlassPanel>
  );
}

/** Buttons, toggles, safety and hold-to-confirm (VD-3 button/toggle states). */
export function ButtonsSection() {
  const [toggles, setToggles] = useState([true, false, true]);
  const [blackout, setBlackout] = useState(false);
  const [confirmed, setConfirmed] = useState(0);
  const toggleDefs = [
    { label: 'Link', color: tokens.color.state.ok },
    { label: 'Quantize 1 bar', color: tokens.color.state.queued },
    { label: 'Audio follow', color: tokens.color.state.warn },
  ] as const;
  const demo: { label: string; state?: DemoState; disabled?: boolean }[] = [
    { label: 'idle' },
    { label: 'hover', state: 'hover' },
    { label: 'pressed', state: 'pressed' },
    { label: 'focus', state: 'focus' },
    { label: 'disabled', disabled: true },
  ];
  return (
    <GlassPanel id="ds-buttons" title="Buttons and safety">
      <div className={css.stack}>
        <div className={css.row}>
          {toggleDefs.map((t, i) => (
            <Toggle
              key={t.label}
              color={t.color}
              pressed={toggles[i] ?? false}
              onPressedChange={(p) => {
                setToggles((prev) => prev.map((v, j) => (j === i ? p : v)));
              }}
            >
              {t.label}
            </Toggle>
          ))}
          <span style={{ flex: 1 }} />
          <Button
            variant="safety"
            size="show"
            aria-pressed={blackout}
            onClick={() => {
              setBlackout((b) => !b);
            }}
          >
            {blackout ? '■ BLACKOUT ON' : 'BLACKOUT'}
          </Button>
          <Button size="show" armed>
            ◉ ARMED
          </Button>
        </div>
        <div className={css.row} data-testid="button-matrix">
          {demo.map((d) => (
            <div key={d.label} className={css.cell} data-cell={d.label}>
              <Button {...(d.state === undefined ? {} : { demoState: d.state })} disabled={d.disabled ?? false}>
                Button
              </Button>
              <Toggle
                pressed
                onPressedChange={() => undefined}
                {...(d.state === undefined ? {} : { demoState: d.state })}
                disabled={d.disabled ?? false}
              >
                On
              </Toggle>
              <span className={css.cellLabel}>{d.label}</span>
            </div>
          ))}
          <div className={css.cell} data-cell="sizes">
            <div className={css.row}>
              <Button size="compact">Compact</Button>
              <Button size="touch">Touch 44</Button>
              <Button size="compact" iconOnly aria-label="Settings">
                ⚙
              </Button>
            </div>
            <span className={css.cellLabel}>sizes</span>
          </div>
          <div className={css.cell} data-cell="hold">
            <HoldButton
              variant="safety"
              onConfirm={() => {
                setConfirmed((n) => n + 1);
              }}
            >
              Hold to PANIC
            </HoldButton>
            <span className={css.cellLabel}>hold-to-confirm · {confirmed}</span>
          </div>
        </div>
      </div>
    </GlassPanel>
  );
}

/** ValueField states (VD-3) and typed entry with units. */
export function FieldsSection() {
  const [bpm, setBpm] = useState(128);
  const [fade, setFade] = useState(250);
  const [hue, setHue] = useState(45);
  const states: { label: string; demo?: DemoState; disabled?: boolean }[] = [
    { label: 'hover', demo: 'hover' },
    { label: 'pressed', demo: 'pressed' },
    { label: 'focus', demo: 'focus' },
    { label: 'disabled', disabled: true },
  ];
  return (
    <GlassPanel
      id="ds-fields"
      title="Value fields"
      actions={<span className={css.note}>drag ↔ · arrows · double-click to type</span>}
    >
      <div className={css.stack}>
        <div className={css.row}>
          <ValueField label="Tempo" value={bpm} min={20} max={300} step={0.01} unit="BPM" onChange={setBpm} />
          <ValueField label="Fade time" value={fade} min={0} max={10000} step={1} unit="ms" onChange={setFade} />
          <ValueField label="Hue" value={hue} min={0} max={360} step={1} unit="°" onChange={setHue} />
        </div>
        <div className={css.row} data-testid="field-matrix">
          {states.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <ValueField
                label={s.label}
                value={72}
                min={0}
                max={100}
                unit="%"
                onChange={() => undefined}
                disabled={s.disabled ?? false}
                {...(s.demo === undefined ? {} : { demoState: s.demo })}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}

/** Meters: static levels with peak hairlines, limiting, live synthetic meter (VD-3). */
export function MetersSection({ engine }: { readonly engine: SyntheticEngine }) {
  return (
    <GlassPanel id="ds-meters" title="Meters" actions={<span className={css.note}>mean bar · peak hold 1.5 s</span>}>
      <div className={css.rowTop} data-testid="meter-matrix">
        {[0, 0.25, 0.5, 0.75, 1].map((level) => (
          <div key={level} className={css.cell} data-cell={`level ${String(level)}`}>
            <Meter label={`Level ${pct(level)}`} mean={level} peak={Math.min(1, level + 0.1)} color={C[8]} />
            <span className={css.cellLabel}>{pct(level)}</span>
          </div>
        ))}
        <div className={css.cell} data-cell="limiting">
          <Meter label="PSU" mean={0.92} peak={1} color={tokens.color.state.warn} limiting />
          <span className={css.cellLabel}>limiting</span>
        </div>
        <div className={css.cell} data-cell="live">
          <Meter label="Synthetic" source={engine.meter} color={C[10]} />
          <span className={css.cellLabel}>live</span>
        </div>
        <div className={css.cell} data-cell="horizontal">
          <Meter label="Output" mean={0.6} peak={0.8} orientation="horizontal" length={160} color={C[11]} />
          <span className={css.cellLabel}>horizontal</span>
        </div>
      </div>
    </GlassPanel>
  );
}
