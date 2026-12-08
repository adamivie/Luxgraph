import { useMemo, useRef, useState } from 'react';

import { usePalette } from '../fx';
import { GlassPanel, RaisedCard } from '../glass/GlassPanel';
import { GlassPopover } from '../glass/GlassPopover';
import { stateColor, STATE_GLYPHS } from '../glyphs';
import { GlowChip } from '../glow/GlowChip';
import { type StateColor, tokens } from '../tokens';
import { Button } from '../widgets/Button';
import { StatusBanner } from '../widgets/StatusBanner';
import { StatusChip } from '../widgets/StatusChip';
import { Tabs } from '../widgets/Tabs';
import { Banner, ToastRegion, ToastView } from '../widgets/Toast';
import { createToastQueue } from '../widgets/toastQueue';
import { Tooltip } from '../widgets/Tooltip';
import * as css from './page.css';
import { type SyntheticEngine } from './synthetic';

const STATES = Object.keys(tokens.color.state) as StateColor[];
const STATE_NAMES: Record<StateColor, string> = {
  ok: 'OK',
  warn: 'Warning',
  error: 'Error',
  info: 'Info',
  live: 'Live',
  armed: 'Armed',
  queued: 'Queued',
  recording: 'Recording',
  ghost: 'Ghost',
};

/** Accent colour chips (24 content swatches) lit by the synthetic meter, state chips, port chips (VD-4/VD-10). */
export function ChipsSection({ engine, intensity }: { readonly engine: SyntheticEngine; readonly intensity: number }) {
  const palette = usePalette();
  const live = engine.running();
  return (
    <GlassPanel
      id="ds-chips"
      title="Accent colour chips"
      actions={<span className={css.note}>glow = live intensity</span>}
    >
      <div className={css.stack}>
        <div className={css.matrix.chips} data-testid="content-chips">
          {tokens.color.content.map((c, i) => (
            <GlowChip
              key={c}
              color={c}
              size={28}
              intensity={intensity}
              source={live && i % 2 === 0 ? engine.glow(c) : null}
              label={`content.${String(i)}`}
            />
          ))}
        </div>
        <hr className={css.divider} />
        <h3 className={css.subhead}>State — always colour + glyph</h3>
        <div className={css.matrix.states} data-testid="state-cells">
          {STATES.map((s) => (
            <RaisedCard key={s} className={css.row} style={{ padding: '8px 10px', gap: 10 }} data-state-cell={s}>
              <GlowChip color={stateColor(s, palette)} intensity={tokens.glow.level.active} size={12} />
              <span data-glyph>{STATE_GLYPHS[s]}</span>
              <span>{STATE_NAMES[s]}</span>
            </RaisedCard>
          ))}
        </div>
        <h3 className={css.subhead}>Status chips</h3>
        <div className={css.row}>
          <StatusChip state="ok" label="Engine" value="2 ms" lit />
          <StatusChip state="warn" label="Render" value="14.2/16.7 ms" lit onClick={() => undefined} />
          <StatusChip state="error" label="Output" value="41 ✓ 2 ▲ 1 ✕" onClick={() => undefined} />
          <StatusChip state="info" label="Clients" value="3" />
          <StatusChip state="queued" label="Compiling…" value="2.1 s" lit />
          <StatusChip state="ok" label="Hover" demoState="hover" onClick={() => undefined} />
          <StatusChip state="ok" label="Focus" demoState="focus" onClick={() => undefined} />
          <StatusChip state="ok" label="Disabled" disabled onClick={() => undefined} />
        </div>
        <h3 className={css.subhead}>Node port types</h3>
        <div className={css.row}>
          {Object.entries(tokens.color.port).map(([name, c]) => (
            <span key={name} className={css.row} style={{ gap: 6 }}>
              <GlowChip color={c} shape="dot" size={10} intensity={tokens.glow.level.active} />
              <span className={css.note}>{name}</span>
            </span>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}

type DemoTab = 'stage' | 'content' | 'perform' | 'arrange' | 'output';

/** Tabs, tooltip, popover (elevation 3), toasts and banners. */
/** A status banner with an action at a wide, a medium and a narrow width (no one-word-per-line title). */
const BANNER_WIDTHS = [560, 340, 240] as const;

export function FeedbackSection() {
  const [tab, setTab] = useState<DemoTab>('perform');
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const queue = useMemo(() => createToastQueue(), []);
  const pushed = useRef(0);
  return (
    <GlassPanel id="ds-feedback" title="Navigation and feedback">
      <div className={css.stack}>
        <div className={css.row}>
          <Tabs
            label="Workspace (demo)"
            idPrefix="ds"
            value={tab}
            onChange={setTab}
            items={[
              { id: 'stage', label: 'Stage' },
              { id: 'content', label: 'Content' },
              { id: 'perform', label: 'Perform' },
              { id: 'arrange', label: 'Arrange', disabled: true },
              { id: 'output', label: 'Output', demoState: 'hover' },
            ]}
          />
          <Tooltip content="Toggle all side panels" shortcut="Ctrl+`" forceOpen>
            <Button size="compact">Tooltip</Button>
          </Tooltip>
          <Button
            ref={anchor}
            size="compact"
            aria-haspopup="dialog"
            aria-expanded={open}
            onClick={() => {
              setOpen((o) => !o);
            }}
          >
            Open popover
          </Button>
          <GlassPopover
            open={open}
            anchorRef={anchor}
            label="Popover demo"
            onClose={() => {
              setOpen(false);
            }}
          >
            <p className={css.ladderTitle}>Floating glass</p>
            <p className={css.ladderMeta}>Escape or a press outside closes it.</p>
            <div className={css.row} style={{ marginTop: 10 }}>
              <Button
                size="compact"
                onClick={() => {
                  setOpen(false);
                }}
              >
                Done
              </Button>
            </div>
          </GlassPopover>
          <Button
            size="compact"
            onClick={() => {
              pushed.current += 1;
              queue.push({
                severity: pushed.current % 3 === 0 ? 'error' : 'info',
                message: 'Switched to low-FX',
                key: 'lowfx',
              });
            }}
          >
            Push toast
          </Button>
        </div>
        <div className={css.grid2}>
          <div className={css.stack} data-testid="toasts">
            <ToastView severity="info" message="Mapping learned: Fader 3 → Roof opacity" onDismiss={() => undefined} />
            <ToastView severity="ok" message="Project saved" />
            <ToastView severity="warn" message="Device ROOF-2 late (14 ms)" count={3} />
            <ToastView
              severity="error"
              message="Compile failed: Plasma (E0214)"
              action={{ label: 'Show', run: () => undefined }}
              onDismiss={() => undefined}
            />
          </div>
          <div className={css.stack} data-testid="banners">
            <Banner severity="warn" message="Reconnecting to engine… (attempt 3)" />
            <Banner
              severity="error"
              message="Safe mode: last show crashed (sig 7f3a…)"
              action={{ label: 'Details', run: () => undefined }}
            />
            <Banner severity="info" message="Resyncing…" />
            <Banner severity="ok" message="Recovered autosave from 14:02" onDismiss={() => undefined} />
          </div>
        </div>
        <h3 className={css.subhead}>Status banners with actions</h3>
        <div className={css.rowTop} data-testid="status-banner-matrix">
          {BANNER_WIDTHS.map((w) => (
            <div key={w} style={{ width: w }} data-banner-width={w}>
              <StatusBanner
                tone="warn"
                glyph="▲"
                title="The engine renders on the CPU — shader nodes are GPU-only and render black"
                actions={<Button size="compact">Retry GPU</Button>}
              >
                Diagnostics lists E0501 and W0503.
              </StatusBanner>
            </div>
          ))}
        </div>
        <ToastRegion queue={queue} />
      </div>
    </GlassPanel>
  );
}
