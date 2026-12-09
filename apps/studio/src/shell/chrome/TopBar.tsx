/**
 * Top bar (07 §6.1): project menu, mode switcher, transport (play, BPM, beat,
 * tap), engine status chips with live glow, and the safety cluster (Arm,
 * Blackout, Panic) which stays above every popover and modal.
 */

import { useCallback, useRef, useState } from 'react';
import { useStore } from 'zustand';

import {
  Avatar,
  Button,
  type GlowSource,
  HoldButton,
  parseColor,
  pulseIntensity,
  rgbToLinear,
  StatusChip,
  type StateColor,
  Tabs,
  Toggle,
  tokens,
  useReducedMotion,
  ValueField,
} from '@/design';
import { type ConnState } from '@/net';
import { useNavigate } from '@/router';
import { type WorkspaceMode } from '@/state';

import { useActionCtx, useRunAction } from '../commands/useActions';
import { hostRequest, reported } from '../engine/calls';
import { type PowerState, psuBudgetA, usePower } from '../engine/power';
import { useOwnClientId, usePresence } from '../engine/presence';
import { engine } from '../engine/requests';
import { useDocSummary } from '../engine/useDoc';
import { useShowLockState } from '../engine/useShowLockState';
import { MenuButton } from '../menus/Menu';
import { MODES, TAB_MODES } from '../modes/modes';
import { useEngine, useServices } from '../services';
import * as css from './chrome.css';
import { useFitLevel } from './useFitLevel';
import { useBeatReadout, useTransportView } from './useTransport';

/** RTT at or above this reads as "99+ms" (exact in the tooltip) and turns the chip to warn. */
export const RTT_WARN_MS = 100;

/**
 * The live Engine chip: the RTT in a fixed 5-character slot (chrome.css.ts `rttChip`), so the
 * chip's width never depends on the measured value; ≥ {@link RTT_WARN_MS} it is shown as
 * "99+ms" in the warn state, the exact value in the tooltip.
 */
export function rttChip(rttMs: number): {
  readonly state: StateColor;
  readonly label: string;
  readonly value: string;
  readonly title: string;
} {
  const ms = Math.round(rttMs);
  const exact = `Engine ${String(ms)} ms`;
  return ms >= RTT_WARN_MS
    ? { state: 'warn', label: 'Engine', value: '99+ms', title: exact }
    : { state: 'ok', label: 'Engine', value: `${String(ms)} ms`, title: exact };
}

function connChip(s: ConnState): {
  readonly state: StateColor;
  readonly label: string;
  readonly value?: string;
  readonly title?: string;
} {
  switch (s.kind) {
    case 'live':
      return rttChip(s.rttMs);
    case 'syncing':
    case 'resyncing':
      return { state: 'info', label: 'Syncing' };
    case 'connecting':
    case 'handshaking':
      return { state: 'info', label: 'Connecting' };
    case 'reconnecting':
      return { state: 'warn', label: 'Reconnecting' };
    case 'auth_required':
      return { state: 'warn', label: 'Sign-in needed' };
    case 'incompatible':
      return { state: 'error', label: 'Incompatible' };
    case 'idle':
      return { state: 'ghost', label: 'Offline' };
  }
}

const OK_LINEAR = rgbToLinear(parseColor(tokens.color.state.ok).rgb);
const ARMED_LINEAR = rgbToLinear(parseColor(tokens.color.state.armed).rgb);

/** A beat-locked glow for the engine chip while live (07 §7.4: glow is engine data). */
function useEngineGlow(live: boolean): GlowSource | null {
  const { connection } = useEngine();
  return useCallback<GlowSource>(
    (now) => {
      if (!live || connection === null) return { color: OK_LINEAR, intensity: tokens.glow.level.idle, stale: !live };
      const t = connection.sync.bus.transport;
      if (!t.playing) return { color: OK_LINEAR, intensity: tokens.glow.level.active };
      const phase = ((t.beatNow(connection.client.clock, now) % 1) + 1) % 1;
      return {
        color: OK_LINEAR,
        intensity: tokens.glow.level.active + (1 - phase) * (1 - tokens.glow.level.active) * 0.6,
      };
    },
    [live, connection],
  );
}

function useArmedGlow(armed: boolean): GlowSource | null {
  const reduced = useReducedMotion();
  return useCallback<GlowSource>(
    (now) => ({
      color: ARMED_LINEAR,
      intensity: armed ? pulseIntensity('armed', { timeMs: now, reducedMotion: reduced }) : tokens.glow.level.idle,
    }),
    [armed, reduced],
  );
}

/** Last segment of an engine-side path (`/shows/Demo Show` → `Demo Show`). */
function baseName(path: string): string | null {
  return (
    path
      .split(/[\\/]/)
      .filter((p) => p !== '')
      .at(-1) ?? null
  );
}

function ProjectMenu() {
  const summary = useDocSummary();
  const status = useStore(useServices().store, (s) => s.status.engine);
  const navigate = useNavigate();
  // The document's project name (the engine-side location, `engine.status.project`, is the tooltip).
  const location = status?.project ?? null;
  const name = summary.projectName ?? (location === null ? null : baseName(location)) ?? 'No project';
  return (
    <MenuButton
      size="compact"
      className={css.projectButton}
      label="Project"
      title={location ?? 'Not saved yet'}
      aria-label={`Project: ${name}${status?.dirty === true ? ' (unsaved changes)' : ''}`}
      items={[
        { label: 'New project…', actionId: 'file.new' },
        { label: 'Open project…', actionId: 'file.open' },
        { label: 'Save', actionId: 'file.save' },
        { label: 'Save as…', actionId: 'file.saveAs' },
        { label: 'Recover…', actionId: 'file.recover' },
        { label: 'Engine connection…', actionId: 'engine.connection', separatorBefore: true },
        { label: 'Keyboard shortcuts', actionId: 'help.shortcuts' },
        {
          label: 'Design system',
          onSelect: () => {
            navigate('/design');
          },
        },
        { label: 'Command palette', actionId: 'palette.open', separatorBefore: true },
      ]}
    >
      <span className={css.projectName}>{name}</span>
      {status?.dirty === true && (
        <span className={css.dirtyDot} aria-hidden="true">
          ●
        </span>
      )}
    </MenuButton>
  );
}

function Transport() {
  const services = useServices();
  const ctx = useActionCtx();
  const run = useRunAction();
  const view = useTransportView();
  const beatRef = useBeatReadout();
  const [draftBpm, setDraftBpm] = useState<number | null>(null);
  const enabled = ctx.connected && services.registry.isEnabled('transport.toggle', ctx);
  const commitBpm = (bpm: number): void => {
    setDraftBpm(null);
    void reported(services.toasts, 'Set tempo', () => engine.transportBpm(hostRequest(services.host), bpm));
  };
  return (
    <div className={css.transport} role="group" aria-label="Transport">
      <Toggle
        size="compact"
        pressed={view.playing}
        disabled={!enabled}
        aria-label={view.playing ? 'Stop transport' : 'Play transport'}
        onPressedChange={() => {
          run('transport.toggle');
        }}
      >
        {view.playing ? '■' : '▶'}
      </Toggle>
      <span ref={beatRef} className={css.beat} aria-label="Beat position" role="timer">
        —
      </span>
      <ValueField
        className={css.bpm}
        label="Tempo (BPM)"
        value={draftBpm ?? view.bpm}
        min={20}
        max={300}
        step={0.1}
        decimals={1}
        disabled={!enabled}
        onChange={(v) => {
          setDraftBpm(v);
        }}
        onGestureEnd={(committed) => {
          if (committed && draftBpm !== null) commitBpm(draftBpm);
          else setDraftBpm(null);
        }}
      />
      <Button
        size="compact"
        className={css.tap}
        disabled={!enabled}
        onClick={() => {
          run('transport.tap');
        }}
      >
        TAP
      </Button>
    </div>
  );
}

/**
 * The power chip (07 §6.1, §17): the worst PSU's estimated load against its usable current
 * (`rated_a · derate`), amber while a PSU limits (lit) or has sustained limiting
 * (`power_limiting` health issue); null without PSUs.
 */
export function powerChip(p: PowerState): {
  readonly state: StateColor;
  readonly label: string;
  readonly value: string;
  readonly title: string;
  readonly lit: boolean;
} | null {
  if (p.model.psus.length === 0 && p.meters.length === 0) return null;
  const name = (id: string): string => p.model.psus.find((q) => q.id === id)?.name ?? id;
  const limiting = p.meters.filter((m) => m.limiting);
  const sustained = [...p.issues];
  let worst: number | null = null;
  let total = 0;
  for (const m of p.meters) {
    total += m.estA;
    const psu = p.model.psus.find((q) => q.id === m.psu);
    const budget = psu === undefined ? 0 : psuBudgetA(psu);
    if (budget > 0) worst = Math.max(worst ?? 0, m.estA / budget);
  }
  const live = p.available && !p.stale && p.meters.length > 0;
  const value = !live ? '—' : worst === null ? `${total.toFixed(1)} A` : `${String(Math.round(worst * 100))}%`;
  const warn = sustained.length > 0 || limiting.length > 0;
  const state: StateColor = !live && sustained.length === 0 ? 'ghost' : warn ? 'warn' : 'ok';
  const label = sustained.length > 0 || limiting.length > 0 ? 'Power limiting' : 'Power';
  const details = [
    ...sustained.map((id) => `${name(id)}: sustained limiting`),
    ...limiting.filter((m) => !p.issues.has(m.psu)).map((m) => `${name(m.psu)}: limiting`),
  ];
  const title = `${label} ${value}${details.length > 0 ? ` · ${details.join(' · ')}` : ''}`;
  return { state, label, value, title, lit: limiting.length > 0 };
}

function PowerChip() {
  const services = useServices();
  const navigate = useNavigate();
  const power = usePower();
  const chip = powerChip(power);
  if (chip === null) return null;
  return (
    <StatusChip
      state={chip.state}
      label={chip.label}
      value={chip.value}
      title={chip.title}
      lit={chip.lit}
      onClick={() => {
        services.ui.getState().requestPanel('output:power');
        navigate(MODES.output.path);
      }}
    />
  );
}

function StatusChips() {
  const services = useServices();
  const conn = useStore(services.store, (s) => s.conn.state);
  const status = useStore(services.store, (s) => s.status.engine);
  const live = conn.kind === 'live';
  const chip = connChip(conn);
  const engineGlow = useEngineGlow(live);
  // Engine status is only current while the session is up; otherwise it is shown as unknown.
  const current = live ? status : null;
  const renderState: StateColor =
    current === null ? 'ghost' : current.render_stalled ? 'error' : current.compiling ? 'info' : 'ok';
  const renderLabel =
    current?.render_stalled === true ? 'Render stalled' : current?.compiling === true ? 'Compiling' : 'Render';
  const renderValue =
    current?.render_hz === undefined || current.render_hz === null
      ? '—'
      : `${String(Math.round(current.render_hz))} Hz`;
  // A narrow bar hides the values, then the labels (chrome.css.ts): the tooltip keeps both.
  return (
    <div className={css.cluster} role="status" aria-label="Engine status">
      <StatusChip
        state={chip.state}
        label={chip.label}
        title={chip.title ?? (chip.value === undefined ? chip.label : `${chip.label} ${chip.value}`)}
        lit={live}
        source={live ? engineGlow : null}
        className={css.rttChip}
        {...(chip.value === undefined ? {} : { value: chip.value })}
        onClick={() => {
          services.ui.getState().setConnectionOpen(true);
        }}
      />
      <StatusChip
        state={renderState}
        label={renderLabel}
        title={`${renderLabel} ${renderValue}`}
        lit={renderState === 'ok'}
        value={renderValue}
      />
      <PowerChip />
    </div>
  );
}

function SafetyCluster() {
  const services = useServices();
  const status = useStore(services.store, (s) => s.status.engine);
  const ctx = useActionCtx();
  const run = useRunAction();
  const armed = status?.armed ?? false;
  const blackout = status?.blackout ?? false;
  const armedGlow = useArmedGlow(armed);
  const can = (id: string): boolean => services.registry.isEnabled(id, ctx);
  return (
    <div className={css.safety} role="group" aria-label="Safety">
      <StatusChip
        state={armed ? 'armed' : 'ghost'}
        label={armed ? 'Armed' : 'Safe'}
        title={armed ? 'Armed: outputs are live' : 'Safe: outputs are not armed'}
        lit={armed}
        source={armedGlow}
      />
      <Toggle
        size="compact"
        pressed={armed}
        aria-label={armed ? 'Disarm outputs' : 'Arm outputs'}
        disabled={!can('output.arm')}
        onPressedChange={() => {
          run('output.arm');
        }}
      >
        ARM
      </Toggle>
      <Button
        size="compact"
        variant="safety"
        armed={blackout}
        aria-pressed={blackout}
        disabled={!can('output.blackout')}
        onClick={() => {
          run('output.blackout');
        }}
      >
        BLACKOUT
      </Button>
      <HoldButton
        size="compact"
        variant="safety"
        disabled={!can('output.panic')}
        aria-label="Panic (hold)"
        onConfirm={() => {
          run('output.panic');
        }}
      >
        PANIC
      </HoldButton>
    </div>
  );
}

/** Other connected clients (07 §6.3 presence): initials in the client's colour, name and mode in the tooltip. */
function PresenceStack() {
  const clients = usePresence();
  const own = useOwnClientId();
  const others = clients.filter((c) => c.client !== own);
  if (others.length === 0) return null;
  const shown = others.slice(0, 5);
  return (
    <div
      className={css.presence}
      role="group"
      aria-label={`Also connected: ${String(others.length)}`}
      title={others.map((c) => `${c.name} · ${c.mode}`).join('\n')}
    >
      <span className={css.presenceAvatars}>
        {shown.map((c) => (
          <span key={c.client} title={`${c.name} · ${c.mode}`} data-testid="presence-avatar">
            <Avatar name={c.name} clientId={c.client} label={`${c.name}, in ${c.mode}`} />
          </span>
        ))}
        {others.length > shown.length && (
          <span className={css.presenceMore}>+{String(others.length - shown.length)}</span>
        )}
      </span>
      {/* A narrow bar shows a count instead (chrome.css.ts, `compactTransport`). */}
      <span className={css.presenceCount} aria-hidden="true">
        +{String(others.length)}
      </span>
    </div>
  );
}

/** The mode tabs as one menu button, for a narrow bar (chrome.css.ts, `modeMenu`). */
function ModeMenu({ mode, reason }: { mode: WorkspaceMode; reason: string | undefined }) {
  return (
    <MenuButton
      size="compact"
      className={css.modeMenu}
      label="Workspace modes"
      aria-label={`Workspace mode: ${MODES[mode].label}`}
      items={TAB_MODES.map((m) => ({
        label: MODES[m].label,
        actionId: `mode.${m}`,
        checked: m === mode,
        ...(reason !== undefined && m !== 'show' ? { disabled: true } : {}),
      }))}
    >
      {MODES[mode].label} ▾
    </MenuButton>
  );
}

export function TopBar({ mode }: { mode: WorkspaceMode }) {
  const run = useRunAction();
  const lock = useShowLockState();
  const reason = lock.lockedOut ? `Show locked by ${lock.by ?? 'an admin'}` : undefined;
  // Gives things up in priority order, measured (chrome.css.ts): nothing is clipped and the
  // safety cluster always stays on screen.
  const bar = useRef<HTMLElement>(null);
  // The flexible part: everything but the safety cluster, which is anchored to the bar's right
  // edge outside it, so its position depends on the viewport width alone.
  const row = useRef<HTMLDivElement>(null);
  useFitLevel(bar, css.TOP_BAR_LEVELS, {}, row);
  return (
    <header ref={bar} className={css.topBar}>
      <div ref={row} className={css.topRow}>
        <span className={css.brand}>LuxGraph</span>
        <ProjectMenu />
        <nav aria-label="Workspace modes">
          <ModeMenu mode={mode} reason={reason} />
          <Tabs
            className={css.modeTabs}
            label="Workspace modes"
            idPrefix="mode"
            items={TAB_MODES.map((m) => ({
              id: m,
              label: MODES[m].label,
              ...(reason !== undefined && m !== 'show' ? { disabled: true, reason } : {}),
            }))}
            value={mode}
            panelId={() => 'workspace-main'}
            onChange={(m) => {
              run(`mode.${m}`);
            }}
          />
        </nav>
        <Transport />
        <span className={css.spacer} />
        <PresenceStack />
        <StatusChips />
      </div>
      <SafetyCluster />
    </header>
  );
}
