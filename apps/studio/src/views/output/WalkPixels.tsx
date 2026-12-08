/**
 * Walk pixels (09 C.4): light one wire node of a prop at a time, at full
 * level, and step through it to find a wiring fault. Previous / next, a node
 * field (1-based), auto-advance and stop; `[` / `]` step from anywhere in
 * Output. The Stage viewport highlights the same node.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useEffect, useId, useState } from 'react';

import { Button, Toggle } from '@/design';
import { grouped, modelNodeCount } from '@/model';

import { useStageDoc } from '../stage/stageContext';
import { useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';

export interface WalkPixelsProps {
  readonly prop: string;
}

const AUTO_HZ = 4;

/** The walk step from `node` by `d`, wrapping within `count` nodes. */
export function walkStep(node: number, d: number, count: number): number {
  if (count <= 0) return 0;
  return (((node + d) % count) + count) % count;
}

export function WalkPixels({ prop }: WalkPixelsProps): ReactNode {
  const doc = useStageDoc();
  const output = useOutputStoreApi();
  const walk = useOutputUi((s) => (s.walk?.prop === prop ? s.walk : null));
  const [auto, setAuto] = useState(false);
  const id = useId();
  const p = doc.props[prop];
  const count = p === undefined ? 0 : (modelNodeCount(p.model) ?? 0);
  const node = walk?.node ?? 0;
  const walking = walk !== null;
  const go = (n: number): void => {
    output.getState().setWalk({ prop, node: walkStep(n, 0, count) });
  };
  useEffect(() => {
    if (!auto || !walking) return;
    const t = setInterval(() => {
      const cur = output.getState().walk;
      if (cur?.prop !== prop) return;
      output.getState().setWalk({ prop, node: walkStep(cur.node, 1, count) });
    }, 1000 / AUTO_HZ);
    return () => {
      clearInterval(t);
    };
  }, [auto, walking, output, prop, count]);
  if (p === undefined || count === 0) return <p className={css.muted}>This prop has no pixels to walk.</p>;
  return (
    <div className={css.fieldControls} role="group" aria-label={`Walk pixels of ${p.name}`}>
      <Button
        size="compact"
        aria-label="Previous pixel"
        onClick={() => {
          go(walkStep(node, -1, count));
        }}
      >
        ‹
      </Button>
      <label className={css.srOnly} htmlFor={id}>
        Walk node
      </label>
      <input
        id={id}
        className={css.input}
        style={{ width: '72px' }}
        type="number"
        min={1}
        max={count}
        value={walk === null ? '' : node + 1}
        placeholder="1"
        onChange={(e) => {
          const n = Number(e.target.value);
          if (Number.isInteger(n) && n >= 1 && n <= count) go(n - 1);
        }}
      />
      <span className={css.muted}>of {grouped(count)}</span>
      <Button
        size="compact"
        aria-label="Next pixel"
        onClick={() => {
          go(walk === null ? 0 : walkStep(node, 1, count));
        }}
      >
        ›
      </Button>
      <Toggle
        size="compact"
        pressed={auto}
        aria-label="Auto-advance"
        onPressedChange={(on) => {
          setAuto(on);
          if (on && walk === null) go(0);
        }}
      >
        Auto
      </Toggle>
      <Button
        size="compact"
        disabled={walk === null}
        onClick={() => {
          setAuto(false);
          output.getState().setWalk(null);
        }}
      >
        Stop
      </Button>
    </div>
  );
}
