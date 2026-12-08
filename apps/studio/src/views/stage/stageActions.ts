/**
 * Stage-mode actions (07 §22.2): tools (V W E R A D M U B), views (F T S P),
 * framing (Home, `.`), overlays (Shift+W wiring, N labels, Alt+A
 * addresses), gizmo space (X), duplicate (Mod+D), array (Shift+A), delete.
 * Camera bookmarks (1…9 recall, Mod+1…9 save) are handled by the focused
 * viewport itself, which wins over the global mode shortcuts.
 *
 * Actions that need the engine or the viewport emit a {@link StageEvent} on
 * the store's event channel; the Stage view performs them.
 *
 * Owner: stage agent.
 */

import { type UiAction } from '@/shell';
import { type ViewKind } from '@/viewport';

import { type StageUiStore } from './stageStore';
import { STAGE_TOOLS } from './tools';

export type StageEvent =
  | { readonly t: 'view'; readonly kind: ViewKind }
  | { readonly t: 'frame'; readonly what: 'all' | 'selection' }
  | { readonly t: 'duplicate' }
  | { readonly t: 'array' }
  | { readonly t: 'delete' }
  | { readonly t: 'import' }
  | { readonly t: 'exportPoints' };

type Listener = (ev: StageEvent) => void;
const channels = new WeakMap<StageUiStore, Set<Listener>>();

/** Subscribes to the store's event channel. */
export function onStageEvent(store: StageUiStore, listener: Listener): () => void {
  let set = channels.get(store);
  if (set === undefined) {
    set = new Set();
    channels.set(store, set);
  }
  set.add(listener);
  return () => {
    set.delete(listener);
  };
}

export function emitStageEvent(store: StageUiStore, ev: StageEvent): void {
  for (const l of channels.get(store) ?? []) l(ev);
}

export function createStageActions(store: StageUiStore): readonly UiAction[] {
  const scope = 'stage' as const;
  const tools: UiAction[] = STAGE_TOOLS.map((t) => ({
    id: `stage.tool.${t.id}`,
    label: `Tool: ${t.label}`,
    group: 'stage',
    scope,
    defaultKeys: [t.key],
    run: () => {
      store.getState().setTool(t.id);
    },
  }));
  const views: UiAction[] = (
    [
      ['front', 'Front view', 'F'],
      ['top', 'Top view', 'T'],
      ['side', 'Side view', 'S'],
      ['perspective', 'Perspective view', 'P'],
    ] as const
  ).map(([kind, label, key]) => ({
    id: `stage.view.${kind}`,
    label,
    group: 'stage',
    scope,
    keywords: ['camera', 'view'],
    defaultKeys: [key],
    run: () => {
      store.getState().setView(kind);
      emitStageEvent(store, { t: 'view', kind });
    },
  }));
  const event = (
    id: string,
    label: string,
    keys: readonly string[],
    ev: StageEvent,
    keywords: readonly string[] = [],
  ): UiAction => ({
    id,
    label,
    group: 'stage',
    scope,
    keywords,
    defaultKeys: keys,
    run: () => {
      emitStageEvent(store, ev);
    },
  });
  const toggle = (
    id: string,
    label: string,
    keys: readonly string[],
    flag: 'showWiring' | 'showLabels' | 'showAddresses' | 'showUnlit' | 'snap' | 'split',
  ): UiAction => ({
    id,
    label,
    group: 'stage',
    scope,
    defaultKeys: keys,
    run: () => {
      store.getState().toggle(flag);
    },
  });
  return [
    ...tools,
    ...views,
    event('stage.frame.all', 'Frame all', ['Home'], { t: 'frame', what: 'all' }, ['zoom', 'fit']),
    event('stage.frame.selection', 'Frame selection', ['.'], { t: 'frame', what: 'selection' }, ['zoom', 'fit']),
    toggle('stage.toggle.wiring', 'Show wiring', ['Shift+W'], 'showWiring'),
    toggle('stage.toggle.labels', 'Show labels', ['N'], 'showLabels'),
    toggle('stage.toggle.addresses', 'Show addresses', ['Alt+A'], 'showAddresses'),
    toggle('stage.toggle.unlit', 'Show unlit bulbs', [], 'showUnlit'),
    toggle('stage.toggle.snap', 'Snap to grid', [], 'snap'),
    toggle('stage.toggle.split', 'Split view', [], 'split'),
    {
      id: 'stage.gizmo.space',
      label: 'Toggle world / local gizmo',
      group: 'stage',
      scope,
      defaultKeys: ['X'],
      run: () => {
        const s = store.getState();
        s.setGizmoSpace(s.gizmoSpace === 'world' ? 'local' : 'world');
      },
    },
    event('stage.duplicate', 'Duplicate selection', ['Mod+D'], { t: 'duplicate' }),
    event('stage.array', 'Array selection', ['Shift+A'], { t: 'array' }),
    event('stage.delete', 'Delete selection', ['Delete', 'Backspace'], { t: 'delete' }),
    event('stage.import', 'Import xLights / points…', [], { t: 'import' }, ['xlights', 'xmodel', 'csv']),
    event('stage.exportPoints', 'Export points CSV…', [], { t: 'exportPoints' }, ['csv', 'points', 'export', 'pixels']),
    {
      id: 'stage.select.none',
      label: 'Clear selection',
      group: 'stage',
      scope,
      defaultKeys: ['Escape'],
      run: () => {
        store.getState().clearSelection();
      },
    },
  ];
}
