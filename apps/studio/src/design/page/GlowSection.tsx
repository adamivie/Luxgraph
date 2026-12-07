import { useEffect, useMemo, useState } from 'react';

import { GlassPanel } from '../glass/GlassPanel';
import { observeResize } from '../glass/observeResize';
import { createCanvasViewportCopy } from '../glass/viewportCopy';
import { GlowChip } from '../glow/GlowChip';
import { tokens } from '../tokens';
import { Toggle } from '../widgets/Button';
import { ClipSlot } from '../widgets/ClipSlot';
import { Fader } from '../widgets/Fader';
import { Meter } from '../widgets/Meter';
import * as css from './page.css';
import { type SyntheticEngine } from './synthetic';

const C = tokens.color.content;
const pct = (v: number): string => `${String(Math.round(v * 100))} %`;
const playing = (m: number): number => tokens.glow.level.active + (1 - tokens.glow.level.active) * m;

export interface GlowSectionProps {
  readonly engine: SyntheticEngine;
  readonly level: number;
  readonly onLevel: (level: number) => void;
  readonly running: boolean;
  readonly onRunning: (running: boolean) => void;
}

/**
 * Data-driven glow (07 §7.4, VD-4): the synthetic meter drives a pad, chips, a
 * fader fill and a meter through the same per-frame paths the LiveBus uses.
 * With the waveform stopped the glow freezes at the slider's level.
 */
export function GlowSection({ engine, level, onLevel, running, onRunning }: GlowSectionProps) {
  return (
    <GlassPanel
      id="ds-glow"
      title="Data-driven glow"
      actions={
        <Toggle size="compact" pressed={running} onPressedChange={onRunning} color={tokens.color.state.live}>
          Test waveform
        </Toggle>
      }
    >
      <div className={css.stack}>
        <div className={css.row}>
          <Fader
            label="Synthetic meter"
            orientation="horizontal"
            length={220}
            value={level}
            format={pct}
            disabled={running}
            onChange={onLevel}
          />
          <span className={css.note} data-testid="glow-level">
            {running ? 'waveform running' : `level ${pct(level)}`}
          </span>
        </div>
        <div className={css.row} data-testid="glow-demo">
          <div className={css.padCell}>
            <ClipSlot
              state="playing"
              name="Driven pad"
              color={C[4]}
              progress={0.4}
              liveGlow={engine.glow(C[4], playing)}
            />
          </div>
          <GlowChip color={C[4]} source={engine.glow(C[4])} size={22} label="Chip lit by meter" />
          <GlowChip color={C[12]} source={engine.glow(C[12])} shape="dot" size={14} label="Dot lit by meter" />
          <GlowChip color={tokens.color.state.ok} intensity={0} shape="dot" size={14} label="Unlit (intensity 0)" />
          <GlowChip color={C[20]} intensity={1} size={22} label="Full (intensity 1)" />
          <Fader
            label="Driven fader"
            value={0.8}
            length={96}
            color={C[4]}
            meter={engine.glow(C[4])}
            onChange={() => undefined}
            hideText
          />
          <Meter label="Synthetic meter" source={engine.meter} color={C[4]} length={96} />
        </div>
      </div>
    </GlassPanel>
  );
}

const EASINGS = Object.entries(tokens.motion.easing).filter(([name]) => name !== 'linear');

/** Motion spine (VD-8): one track per easing; reduced motion makes every move instant. */
export function MotionSection() {
  const [played, setPlayed] = useState(false);
  return (
    <GlassPanel
      id="ds-motion"
      title="Motion"
      actions={
        <Toggle size="compact" pressed={played} onPressedChange={setPlayed}>
          Play
        </Toggle>
      }
    >
      <div className={css.stack} data-testid="motion-demo" {...(played ? { 'data-played': '' } : {})}>
        {EASINGS.map(([name, curve]) => (
          <div key={name} className={css.row}>
            <span className={css.cellLabel} style={{ width: 72 }}>
              {name}
            </span>
            <div className={css.motionTrack}>
              <span className={css.motionDot} data-easing={name} style={{ transitionTimingFunction: curve }} />
            </div>
            <code className={css.note}>{curve}</code>
          </div>
        ))}
        <p className={css.note}>
          Durations {tokens.motion.duration.fast}–{tokens.motion.duration.slow} ms. Glow is never tweened: it follows
          data per frame.
        </p>
      </div>
    </GlassPanel>
  );
}

/** Deterministic, busy content standing in for the 3D viewport. */
function drawViewport(canvas: HTMLCanvasElement): void {
  const rect = canvas.getBoundingClientRect();
  const w = Math.max(1, Math.round(rect.width));
  const h = Math.max(1, Math.round(rect.height));
  if (canvas.width !== w) canvas.width = w;
  if (canvas.height !== h) canvas.height = h;
  const ctx = canvas.getContext('2d');
  if (ctx === null) return;
  ctx.fillStyle = tokens.color.well.deep;
  ctx.fillRect(0, 0, w, h);
  const stripe = Math.max(8, Math.round(w / 24));
  for (let i = 0; i * stripe < w; i += 1) {
    ctx.fillStyle = C[(i * 5) % C.length] ?? tokens.color.accent.ui;
    ctx.fillRect(i * stripe, 0, stripe / 2, h);
  }
  for (let i = 0; i < 9; i += 1) {
    ctx.fillStyle = C[(i * 7 + 3) % C.length] ?? tokens.color.accent.ui;
    ctx.beginPath();
    ctx.arc(((i + 0.5) / 9) * w, h * (0.3 + (0.4 * ((i * 37) % 10)) / 10), 18 + ((i * 13) % 20), 0, Math.PI * 2);
    ctx.fill();
  }
}

/**
 * Glass over the viewport (07 §7.2, VD-7): left, a panel drawing the
 * pre-blurred ¼-res copy; right, the same panel using CSS `backdrop-filter`.
 * The two should be visually equivalent.
 */
export function ViewportGlassSection() {
  const [canvas, setCanvas] = useState<HTMLCanvasElement | null>(null);
  const copy = useMemo(() => (canvas === null ? null : createCanvasViewportCopy(canvas)), [canvas]);
  const [refCanvas, setRefCanvas] = useState<HTMLCanvasElement | null>(null);

  useEffect(() => {
    if (canvas === null || copy === null) return undefined;
    // The content is static: draw and copy once per layout (observe fires once on start).
    // Each layout is a new "frame", one second apart for the copy's rate limit.
    let frame = 0;
    return observeResize(canvas, () => {
      frame += 1;
      drawViewport(canvas);
      copy.update(frame * 1000);
    });
  }, [canvas, copy]);

  useEffect(() => {
    if (refCanvas === null) return undefined;
    return observeResize(refCanvas, () => {
      drawViewport(refCanvas);
    });
  }, [refCanvas]);

  return (
    <GlassPanel id="ds-viewport" title="Glass over the viewport">
      <div className={css.grid2} data-testid="viewport-glass">
        <div className={css.stack}>
          <div className={css.viewportFrame}>
            <canvas ref={setCanvas} className={css.viewportCanvas} aria-hidden="true" />
            {copy !== null && (
              <GlassPanel
                nested={false}
                viewportCopy={copy}
                className={css.viewportPanel}
                data-testid="viewport-copy-panel"
              >
                <span className={css.note}>
                  Pre-blurred copy (¼ res, σ {(tokens.blur.panel * tokens.blur.viewportCopyScale).toFixed(1)} px)
                </span>
              </GlassPanel>
            )}
          </div>
        </div>
        <div className={css.stack}>
          <div className={css.viewportFrame}>
            <canvas ref={setRefCanvas} className={css.viewportCanvas} aria-hidden="true" />
            <GlassPanel className={css.viewportPanel} data-testid="viewport-css-panel">
              <span className={css.note}>CSS backdrop-filter reference</span>
            </GlassPanel>
          </div>
        </div>
      </div>
    </GlassPanel>
  );
}
