/**
 * Test pattern menu (07 §12, R10): pattern, scope (everything, the selected
 * controller or port, or a prop), level and chase speed. Level defaults to
 * 100 % and is never capped. Full white (a power test) needs a 1.5 s hold,
 * which sends the confirm token. One overlay runs at a time; a new pattern
 * replaces the previous one.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useId, useRef, useState } from 'react';

import { Button, GlassPopover, HoldButton } from '@/design';
import { type TestPattern } from '@/gen/proto';
import { orderedControllers, portLabel } from '@/model';
import { useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';
import { type TestTarget } from './outputStore';
import { PATTERNS, patternOf, type PatternKind, startTest, stopAllTests } from './tests';

export interface TestPatternMenuProps {
  /** Scope to start with (else the store's test target). */
  readonly target?: TestTarget;
}

function targetKey(t: TestTarget): string {
  switch (t.k) {
    case 'all':
      return 'all';
    case 'controller':
      return `c:${t.id}`;
    case 'port':
      return `p:${t.controller}:${String(t.port)}`;
    case 'prop':
      return `prop:${t.id}`;
  }
}

/** Every scope the menu offers, in display order. */
export function targetOptions(
  doc: ReturnType<typeof useStageDoc>,
): readonly { readonly key: string; readonly label: string; readonly target: TestTarget }[] {
  const out: { key: string; label: string; target: TestTarget }[] = [
    { key: 'all', label: 'All outputs', target: { k: 'all' } },
  ];
  for (const c of orderedControllers(doc)) {
    out.push({ key: `c:${c.id}`, label: c.name, target: { k: 'controller', id: c.id } });
    for (const p of c.ports)
      out.push({
        key: `p:${c.id}:${String(p.index)}`,
        label: `${c.name} · ${portLabel(p.index)}`,
        target: { k: 'port', controller: c.id, port: p.index },
      });
  }
  for (const p of Object.values(doc.props).sort((a, b) => a.name.localeCompare(b.name)))
    out.push({ key: `prop:${p.id}`, label: `Prop: ${p.name}`, target: { k: 'prop', id: p.id } });
  return out;
}

export function TestPatternMenu({ target }: TestPatternMenuProps): ReactNode {
  const services = useServices();
  const doc = useStageDoc();
  const output = useOutputStoreApi();
  const storeTarget = useOutputUi((s) => s.testTarget);
  const level = useOutputUi((s) => s.testLevel);
  const anchor = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [kind, setKind] = useState<PatternKind>('chase');
  const [speed, setSpeed] = useState(8);
  const id = useId();
  const scope = target ?? storeTarget;
  const options = targetOptions(doc);
  const start = (pattern: TestPattern): void => {
    void startTest(services, scope, pattern, level);
  };
  return (
    <>
      <Button
        ref={anchor}
        size="compact"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        Test pattern
      </Button>
      <GlassPopover
        open={open}
        onClose={() => {
          setOpen(false);
        }}
        anchorRef={anchor}
        label="Test pattern"
        side="bottom"
        align="end"
      >
        <div className={css.menu}>
          <div className={css.field}>
            <label htmlFor={`${id}-scope`}>Scope</label>
            <select
              id={`${id}-scope`}
              className={css.select}
              value={targetKey(scope)}
              onChange={(e) => {
                const t = options.find((o) => o.key === e.target.value);
                if (t !== undefined) output.getState().setTestTarget(t.target);
              }}
            >
              {options.map((o) => (
                <option key={o.key} value={o.key}>
                  {o.label}
                </option>
              ))}
            </select>
          </div>
          <div className={css.field}>
            <label htmlFor={`${id}-pattern`}>Pattern</label>
            <select
              id={`${id}-pattern`}
              className={css.select}
              value={kind}
              onChange={(e) => {
                const k = PATTERNS.find((p) => p.kind === e.target.value)?.kind;
                if (k !== undefined) setKind(k);
              }}
            >
              {PATTERNS.map((p) => (
                <option key={p.kind} value={p.kind}>
                  {p.label}
                </option>
              ))}
            </select>
          </div>
          {kind === 'chase' && (
            <div className={css.field}>
              <label htmlFor={`${id}-speed`}>Speed</label>
              <span className={css.fieldControls}>
                <input
                  id={`${id}-speed`}
                  className={css.range}
                  type="range"
                  min={1}
                  max={60}
                  value={speed}
                  onChange={(e) => {
                    setSpeed(Number(e.target.value));
                  }}
                />
                <span className={css.monoText}>{speed} px/s</span>
              </span>
            </div>
          )}
          <div className={css.field}>
            <label htmlFor={`${id}-level`}>Level</label>
            <span className={css.fieldControls}>
              <input
                id={`${id}-level`}
                className={css.range}
                type="range"
                min={0}
                max={100}
                value={Math.round(level * 100)}
                aria-valuetext={`${String(Math.round(level * 100))} %`}
                onChange={(e) => {
                  output.getState().setTestLevel(Number(e.target.value) / 100);
                }}
              />
              <span className={css.monoText}>{Math.round(level * 100)} %</span>
            </span>
          </div>
          <div className={css.menuGrid}>
            <Button
              size="compact"
              onClick={() => {
                start(patternOf(kind, kind === 'chase' ? speed : null));
              }}
            >
              Start
            </Button>
            <Button
              size="compact"
              onClick={() => {
                void stopAllTests(services);
              }}
            >
              Stop all
            </Button>
          </div>
          <HoldButton
            size="compact"
            variant="safety"
            aria-label="Full white power test (hold)"
            onConfirm={() => {
              start({ kind: 'full_white' });
            }}
          >
            Hold for full white
          </HoldButton>
          <p className={css.muted}>Full white draws the most current your supplies will see. Hold to confirm.</p>
        </div>
      </GlassPopover>
    </>
  );
}
