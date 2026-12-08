/**
 * Living design-system section for the node editor widgets (07 §8.7,
 * docs/dev/M1c-B2-node-editor.md §4.2): the angle dial (rest / hover /
 * pressed / focus / disabled, VD-3) and the colour popover's OKLCh wheel with
 * an HDR value above 1 (no brightness cap). Deterministic under `?frozen`
 * (VD-4): fixed values, no animation.
 *
 * Owner: panels agent.
 */

import { useState } from 'react';

import { GlassPanel } from '../glass/GlassPanel';
import { AngleDial } from '../widgets/AngleDial';
import { ColorWheel, type Rgbw } from '../widgets/ColorWheel';
import { type DemoState } from '../widgets/types';
import * as css from './page.css';

const STATES: readonly { readonly label: string; readonly demo?: DemoState; readonly disabled?: boolean }[] = [
  { label: 'rest' },
  { label: 'hover', demo: 'hover' },
  { label: 'pressed', demo: 'pressed' },
  { label: 'focus', demo: 'focus' },
  { label: 'disabled', disabled: true },
];

/** Largest colour component the demo wheel allows (the Frame HDR range). */
const DEMO_COLOR_MAX = 64;

/** Angle dials and the colour wheel of the node inspector. */
export function GraphWidgetsSection() {
  const [angle, setAngle] = useState(135);
  const [turns, setTurns] = useState(-450);
  const [color, setColor] = useState<Rgbw>([2.4, 0.6, 0.15, 0]);
  const [white, setWhite] = useState<Rgbw>([0.2, 0.5, 1, 0.75]);
  return (
    <GlassPanel
      id="ds-graph-widgets"
      title="Angle dial · colour wheel"
      actions={<span className={css.note}>arrows · PageUp/PageDown 15° · double-click resets · drag the wheel</span>}
    >
      <div className={css.stack}>
        <div className={css.matrix.knobs} data-testid="angle-matrix">
          {STATES.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <AngleDial
                label={`Angle ${s.label}`}
                value={angle}
                defaultValue={0}
                {...(s.demo === undefined ? {} : { demoState: s.demo })}
                {...(s.disabled === true ? { disabled: true } : {})}
                onChange={setAngle}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
        <div className={css.row}>
          <AngleDial
            label="Rotation (±2 turns)"
            value={turns}
            min={-720}
            max={720}
            defaultValue={0}
            onChange={setTurns}
          />
          <AngleDial label="Hue (compact)" size="compact" value={angle} defaultValue={0} onChange={setAngle} />
        </div>
        <div className={css.grid2}>
          <ColorWheel label="Tint (HDR)" value={color} max={DEMO_COLOR_MAX} onChange={setColor} />
          <ColorWheel label="Wash (RGBW)" value={white} max={DEMO_COLOR_MAX} onChange={setWhite} />
        </div>
      </div>
    </GlassPanel>
  );
}
