/**
 * Output `UiAction`s (07 §12, §22.2), scoped to Output mode: stop all tests
 * (Esc), find address (Ctrl+F), identify the selected controller or port
 * (I, full level), walk next / previous ([ ]), the colour-order wizard of
 * the selected port, and the test pattern on the selection (T, chase at the
 * set level). Blackout, panic and arm are the shell's global safety actions.
 *
 * Owner: patch agent.
 */

import { modelNodeCount, readStage } from '@/model';
import { type ShellServices, type UiAction } from '@/shell';

import { engineRequest } from './outputContext';
import { type OutputUiStore, type TestTarget } from './outputStore';
import { startTest, stopAllTests } from './tests';

/** The test scope of the current selection (port, else controller, else everything). */
export function selectionTarget(store: OutputUiStore): TestTarget {
  const s = store.getState();
  if (s.controller !== null && s.port !== null) return { k: 'port', controller: s.controller, port: s.port };
  if (s.controller !== null) return { k: 'controller', id: s.controller };
  return { k: 'all' };
}

export function createOutputActions(services: ShellServices, store: OutputUiStore): readonly UiAction[] {
  const scope = 'output' as const;
  const connected = (ctx: { readonly connected: boolean }): boolean => ctx.connected;
  const walkBy = (d: number): void => {
    const w = store.getState().walk;
    if (w === null) return;
    const prop = readStage(services.store.getState().doc.view['stage']).doc.props[w.prop];
    const count = prop === undefined ? 0 : (modelNodeCount(prop.model) ?? 0);
    if (count === 0) return;
    store.getState().setWalk({ prop: w.prop, node: (((w.node + d) % count) + count) % count });
  };
  return [
    {
      id: 'output.tests.stop',
      label: 'Stop all tests and identifies',
      group: 'output',
      scope,
      keywords: ['test', 'identify', 'stop', 'walk'],
      defaultKeys: ['Escape'],
      when: connected,
      run: async () => {
        store.getState().setWalk(null);
        await stopAllTests(services);
      },
    },
    {
      id: 'output.find',
      label: 'Find address',
      group: 'output',
      scope,
      keywords: ['universe', 'channel', 'address', 'byte'],
      defaultKeys: ['Mod+F'],
      run: () => {
        document.querySelector<HTMLInputElement>('[data-output-find]')?.focus();
      },
    },
    {
      id: 'output.identify',
      label: 'Identify selected controller or port',
      group: 'output',
      scope,
      keywords: ['identify', 'find', 'flash'],
      defaultKeys: ['I'],
      when: (ctx) => ctx.connected && store.getState().controller !== null,
      run: async () => {
        const s = store.getState();
        if (s.controller === null) return;
        await engineRequest(
          services,
          'output.identify',
          { controller: s.controller, ...(s.port === null ? {} : { port: s.port }), on: true, duration_s: 10 },
          'Identify',
        );
      },
    },
    {
      id: 'output.test.selection',
      label: 'Chase test on the selection',
      group: 'output',
      scope,
      keywords: ['test', 'pattern', 'chase'],
      defaultKeys: ['T'],
      when: connected,
      run: async () => {
        const target = selectionTarget(store);
        store.getState().setTestTarget(target);
        await startTest(services, target, { kind: 'chase', speed_hz: null }, store.getState().testLevel);
      },
    },
    {
      id: 'output.walk.next',
      label: 'Walk: next pixel',
      group: 'output',
      scope,
      keywords: ['walk', 'pixel'],
      defaultKeys: [']'],
      when: () => store.getState().walk !== null,
      run: () => {
        walkBy(1);
      },
    },
    {
      id: 'output.walk.prev',
      label: 'Walk: previous pixel',
      group: 'output',
      scope,
      keywords: ['walk', 'pixel'],
      defaultKeys: ['['],
      when: () => store.getState().walk !== null,
      run: () => {
        walkBy(-1);
      },
    },
    {
      id: 'output.colorOrder.wizard',
      label: 'Colour order wizard for the selected port',
      group: 'output',
      scope,
      keywords: ['colour', 'color', 'order', 'rgb', 'grb', 'wizard'],
      when: (ctx) => ctx.connected && store.getState().port !== null,
      run: () => {
        const s = store.getState();
        if (s.controller === null || s.port === null) return;
        services.ui.getState().select({ k: 'port', id: s.controller, port: s.port });
        s.setWizard({ step: 'idle' });
      },
    },
  ];
}
