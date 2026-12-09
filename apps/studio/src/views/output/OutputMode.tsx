/**
 * Output mode (07 §12, 09 §C): devices panel (discovered + configured),
 * port strips, universe map, guardrails, the active-tests chip and the
 * blackout / freeze / dim / test pattern toolbar; click-to-address and
 * find-address readouts. No brightness or strobe caps: test and identify
 * patterns default to 100%.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useEffect, useState } from 'react';
import { useStore } from 'zustand';

import { Button, StatusChip, Tabs } from '@/design';
import { type Controller, hasUniverses, setPortAlignment, setSplitPixels, universeLayout } from '@/model';
import { EmptyState, type ShellServices, useServices, useShellUi } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { ActiveTestsChip } from './ActiveTestsChip';
import { AddControllerHost } from './AddControllerSheet';
import { DevicesPanel, isSending } from './DevicesPanel';
import { FindAddress } from './FindAddress';
import { GuardrailsPanel } from './GuardrailsPanel';
import { InstallerSheet } from './InstallerSheet';
import { createOutputActions } from './outputActions';
import { applyPatch, outputStoreFor, useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';
import { type OutputUiState } from './outputStore';
import { PortStrips } from './PortStrips';
import { PowerPanel } from './PowerPanel';
import { TestPatternMenu } from './TestPatternMenu';
import { FloatingPreview } from '../stage/PreviewPip';
import { UniverseMap } from './UniverseMap';
import { usePatchData } from './usePatchData';

/** Blackout button feedback (07 U9): never fake success. */
export type BlackoutFeedback = 'idle' | 'sent' | 'failed';

/**
 * Sends `output.blackout {on}`; resolves `failed` when the engine is not
 * reachable or refuses (the button then shows NOT SENT and stays unpressed).
 */
export async function sendBlackout(services: ShellServices, on: boolean): Promise<BlackoutFeedback> {
  const connection = services.host.getSnapshot().connection;
  if (connection === null || services.store.getState().conn.state.kind !== 'live') return 'failed';
  try {
    await connection.client.request('output.blackout', { on });
    return 'sent';
  } catch {
    return 'failed';
  }
}

function BlackoutButton() {
  const services = useServices();
  const confirmed = useStore(services.store, (s) => s.status.engine?.blackout ?? false);
  const live = useStore(services.store, (s) => s.conn.state.kind === 'live');
  const [feedback, setFeedback] = useState<{ readonly state: BlackoutFeedback; readonly on: boolean }>({
    state: 'idle',
    on: false,
  });
  // Local echo until `engine.status` confirms the requested state (07 U9).
  const awaiting = feedback.state === 'sent' && feedback.on !== confirmed;
  const pressed = live && (awaiting ? feedback.on : confirmed);
  const fire = (): void => {
    const on = !pressed;
    setFeedback({ state: 'sent', on });
    void sendBlackout(services, on).then((r) => {
      setFeedback((f) => (f.on === on ? { state: r, on } : f));
    });
  };
  const status =
    feedback.state === 'failed' ? 'NOT SENT — engine unreachable' : awaiting ? 'Sent' : pressed ? 'Confirmed' : '';
  return (
    <span className={css.toolGroup}>
      <Button
        size="compact"
        variant="safety"
        armed={pressed}
        aria-pressed={pressed}
        aria-label="Output blackout"
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.preventDefault();
          fire();
        }}
        onKeyDown={(e) => {
          if (e.key !== 'Enter' && e.key !== ' ') return;
          e.preventDefault();
          fire();
        }}
      >
        Blackout
      </Button>
      <span
        className={feedback.state === 'failed' ? css.error : css.muted}
        role={feedback.state === 'failed' ? 'alert' : 'status'}
        data-blackout-status={feedback.state}
      >
        {status}
      </span>
    </span>
  );
}

const PANELS: readonly { readonly id: OutputUiState['panel']; readonly label: string }[] = [
  { id: 'strips', label: 'Ports' },
  { id: 'universes', label: 'Universes' },
  { id: 'guardrails', label: 'Guardrails' },
  { id: 'installer', label: 'Installer sheet' },
  { id: 'power', label: 'Power' },
];

function LayoutToggles({ c }: { readonly c: Controller }) {
  const services = useServices();
  const layout = universeLayout(c);
  if (layout === null)
    return <span className={css.muted}>Byte stream (DDP): pixels pack back to back, no universes.</span>;
  return (
    <span className={css.toolGroup}>
      <label className={css.check}>
        <input
          type="checkbox"
          checked={layout.portAlignment === 'new_universe'}
          onChange={(e) => {
            void applyPatch(services, setPortAlignment(c.id, e.target.checked));
          }}
        />
        Each port starts a new universe
      </label>
      <label className={css.check}>
        <input
          type="checkbox"
          checked={layout.splitPixels}
          onChange={(e) => {
            void applyPatch(services, setSplitPixels(c.id, e.target.checked));
          }}
        />
        Split pixels across universes
      </label>
    </span>
  );
}

function ReadoutBar() {
  const doc = useStageDoc();
  const readout = useOutputUi((s) => s.readout);
  const walk = useOutputUi((s) => s.walk);
  const output = useOutputStoreApi();
  return (
    <div className={css.readoutBar} role="region" aria-label="Address readout">
      {readout === null ? (
        <span className={css.muted}>
          Click a run or a universe span, or type an address (U12.301) to see what is patched there.
        </span>
      ) : (
        <output className={css.readout} aria-live="polite" data-tone={readout.tone}>
          {readout.text}
        </output>
      )}
      <span className={css.spacer} />
      {walk !== null && (
        <>
          <StatusChip
            state="live"
            lit
            label="Walking"
            value={`${doc.props[walk.prop]?.name ?? walk.prop} · pixel ${String(walk.node + 1)}`}
          />
          <Button
            size="compact"
            onClick={() => {
              output.getState().setWalk(null);
            }}
          >
            Stop walk
          </Button>
        </>
      )}
    </div>
  );
}

/** Registers the Output actions while the mode is mounted. */
function useOutputActions(): void {
  const services = useServices();
  useEffect(() => {
    const offs = createOutputActions(services, outputStoreFor(services)).map((a) => services.registry.register(a));
    return () => {
      for (const off of offs) off();
    };
  }, [services]);
}

export function OutputMode(): ReactNode {
  const services = useServices();
  const hasDoc = useStore(services.store, (s) => s.doc.rev !== null);
  const data = usePatchData();
  const output = useOutputStoreApi();
  const selected = useOutputUi((s) => s.controller);
  const panel = useOutputUi((s) => s.panel);
  const shellSel = useShellUi((s) => s.selection);
  const panelRequest = useShellUi((s) => s.panelRequest);
  useOutputActions();
  // The top bar's power chip opens the power panel (a shell request, taken once).
  useEffect(() => {
    if (panelRequest !== 'output:power') return;
    output.getState().setPanel('power');
    services.ui.getState().requestPanel(null);
  }, [panelRequest, output, services]);
  if (!hasDoc)
    return (
      <EmptyState title="Output" next="Connect to an engine to see its controllers and their health.">
        Output lists the stage's controllers (Art-Net, sACN, DDP…) with live health, their ports and universes, and lets
        you patch, test and identify them.
      </EmptyState>
    );
  const sending = data.controllers.filter((m) => isSending(m.controller, m.health)).length;
  const fromShell = shellSel?.k === 'controller' || shellSel?.k === 'port' ? shellSel.id : null;
  const current =
    data.controllers.find((m) => m.controller.id === (selected ?? fromShell))?.controller ??
    data.controllers[0]?.controller ??
    null;
  const guardrails = data.guardrails?.guardrails.length ?? 0;
  const tabs = PANELS.map((p) =>
    p.id === 'guardrails' && guardrails > 0 ? { ...p, label: `Guardrails (${String(guardrails)})` } : p,
  ).filter((p) => p.id !== 'universes' || current === null || hasUniverses(current));
  const shown = tabs.some((t) => t.id === panel) ? panel : 'strips';
  return (
    <div className={css.root}>
      {/* Collapsed by default and low in the corner: expanded it would cover the port table. */}
      <FloatingPreview mode="output" bottom={10} defaultCollapsed />
      <div className={css.header} role="group" aria-label="Output toolbar">
        <h2 className={css.title}>Output</h2>
        <span className={css.subtitle}>
          {String(data.controllers.length)} configured · {String(sending)} sending
        </span>
        <FindAddress />
        <span className={css.spacer} />
        <ActiveTestsChip />
        <TestPatternMenu />
        <BlackoutButton />
      </div>

      <section className={`${css.panel} ${css.devicesPanel}`} aria-label="Devices">
        <div className={css.panelHeader}>
          <h3 className={css.panelTitle}>Controllers</h3>
          <span className={css.spacer} />
          <Button
            size="compact"
            onClick={() => {
              output.getState().setAddSheet({ k: 'new' });
            }}
          >
            Add controller…
          </Button>
        </div>
        <div className={css.scroll}>
          <DevicesPanel />
        </div>
      </section>

      <section className={css.panel} aria-label={current === null ? 'Patch' : `${current.name} patch`}>
        {current === null ? (
          <div className={css.body}>
            <p className={css.hint}>This project does not send to any lighting controller yet.</p>
          </div>
        ) : (
          <>
            <div className={css.panelHeader}>
              <h3 className={css.panelTitle}>{current.name}</h3>
              <LayoutToggles c={current} />
              <span className={css.spacer} />
              <Tabs
                label="Output panels"
                idPrefix="output"
                items={tabs}
                value={shown}
                onChange={(id) => {
                  output.getState().setPanel(id);
                }}
                panelId={(id) => `output-panel-${id}`}
              />
            </div>
            <div
              className={css.scroll}
              role="tabpanel"
              id={`output-panel-${shown}`}
              aria-labelledby={`output-tab-${shown}`}
            >
              <div className={css.body}>
                {shown === 'strips' && <PortStrips controller={current.id} />}
                {shown === 'universes' && <UniverseMap controller={current.id} />}
                {shown === 'guardrails' && <GuardrailsPanel />}
                {shown === 'installer' && <InstallerSheet controller={current.id} />}
                {shown === 'power' && <PowerPanel />}
              </div>
            </div>
          </>
        )}
      </section>

      <ReadoutBar />
      <AddControllerHost />
    </div>
  );
}
