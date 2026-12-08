import { useMemo, useState } from 'react';

import { Link } from '@/router';

import { setFxMode, setMotionSetting, setPalette, useFxMode, usePalette, useReducedMotion } from './fx';
import {
  ButtonsSection,
  FadersSection,
  FieldsSection,
  KnobsSection,
  MetersSection,
  PadsSection,
} from './page/ControlSections';
import {
  InspectorFieldsSection,
  SegmentedSlidersSection,
  ToolButtonsSection,
  TreePerfSection,
} from './page/EditorSections';
import { ChipsSection, FeedbackSection } from './page/FeedbackSections';
import { GlowSection, MotionSection, ViewportGlassSection } from './page/GlowSection';
import { GraphWidgetsSection } from './page/GraphWidgetSections';
import { ShaderEditorSection } from './page/ShaderEditorSection';
import * as css from './page/page.css';
import { createSyntheticEngine } from './page/synthetic';
import { ColorTokens, ContrastTable, ElevationLadder, Typography } from './page/TokenSections';
import { grain, vignette } from './recipes.css';
import { tokens } from './tokens';
import { Toggle } from './widgets/Button';

export { colorSwatches } from './page/TokenSections';

const INITIAL_LEVEL = 0.62;

/** `?frozen` starts with the test waveform stopped, so the page is deterministic (visual goldens). */
function startsFrozen(): boolean {
  return typeof window !== 'undefined' && new URLSearchParams(window.location.search).has('frozen');
}

/**
 * Living design-system page (07 §7.7, route `/design`): tokens, contrast,
 * elevation, every M1 widget in every state, data-driven glow fed by a
 * synthetic meter, motion, and glass over the viewport. The toolbar switches
 * low-FX, reduced motion and the CVD palette for the whole app.
 */
export default function DesignSystemPage() {
  const [running, setRunning] = useState(() => !startsFrozen());
  const [level, setLevel] = useState(INITIAL_LEVEL);
  const engine = useMemo(() => {
    const e = createSyntheticEngine(INITIAL_LEVEL);
    e.setRunning(!startsFrozen());
    return e;
  }, []);
  const fx = useFxMode();
  const reduced = useReducedMotion();
  const palette = usePalette();

  return (
    <div className={css.page}>
      <div className={css.backdrop} aria-hidden="true" />
      <div className={vignette} aria-hidden="true" />
      <div className={grain} aria-hidden="true" />
      <main className={css.content}>
        <header className={css.header}>
          <div>
            <p className={css.kicker}>LuxGraph Studio · Design system</p>
            <h1 className={css.title}>Design system</h1>
            <p className={css.lede}>
              Dark glass over a living stage: physical controls, light that comes from data. Every component in every
              state, driven by a synthetic engine.
            </p>
          </div>
          <nav className={css.toolbar} aria-label="Design page options">
            <Toggle
              size="compact"
              pressed={fx === 'low'}
              onPressedChange={(p) => {
                setFxMode(p ? 'low' : 'normal');
              }}
            >
              Low-FX
            </Toggle>
            <Toggle
              size="compact"
              pressed={reduced}
              onPressedChange={(p) => {
                setMotionSetting(p ? 'reduced' : 'system');
              }}
            >
              Reduced motion
            </Toggle>
            <Toggle
              size="compact"
              pressed={palette === 'cvd'}
              onPressedChange={(p) => {
                setPalette(p ? 'cvd' : 'default');
              }}
            >
              CVD palette
            </Toggle>
            <Link to="/">Back to Studio</Link>
          </nav>
        </header>

        <ColorTokens />
        <div className={css.grid2}>
          <ContrastTable />
          <Typography />
        </div>
        <ElevationLadder />
        <GlowSection
          engine={engine}
          level={level}
          running={running}
          onLevel={(v) => {
            engine.setLevel(v);
            setLevel(v);
          }}
          onRunning={(r) => {
            engine.setRunning(r);
            setRunning(r);
          }}
        />
        <PadsSection engine={engine} />
        <div className={css.grid2}>
          <KnobsSection />
          <FadersSection engine={engine} />
        </div>
        <ButtonsSection />
        <div className={css.grid2}>
          <FieldsSection />
          <MetersSection engine={engine} />
        </div>
        <div className={css.grid2}>
          <SegmentedSlidersSection />
          <ToolButtonsSection />
        </div>
        <div className={css.grid2}>
          <InspectorFieldsSection />
          <TreePerfSection />
        </div>
        <GraphWidgetsSection />
        <ShaderEditorSection />
        <ChipsSection engine={engine} intensity={running ? tokens.glow.level.active : level} />
        <FeedbackSection />
        <div className={css.grid2}>
          <MotionSection />
          <ViewportGlassSection />
        </div>
      </main>
    </div>
  );
}
