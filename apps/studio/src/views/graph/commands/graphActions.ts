/**
 * Node editor actions in the shell command registry (07 §6.4: palette,
 * menus, shortcuts) and their default keys (07 §22.2 graph group):
 *
 * | Action | Keys |
 * |---|---|
 * | Add node (palette) | Tab, double-click, Space while dragging a wire |
 * | Delete / delete with reconnect | Delete, Backspace / Mod+Backspace |
 * | Copy / cut / paste / duplicate | Mod+C / Mod+X / Mod+V / Mod+D |
 * | Select all / none | Mod+A / Escape |
 * | Bypass / mute selected | B / Shift+M |
 * | Frame selection / all | F / Shift+F (Home) |
 * | Group into subgraph / explode | Mod+G / Mod+Shift+G |
 * | Enter / exit subgraph | Enter / Backspace or Escape at empty selection |
 * | Toggle minimap / snap | M / Shift+S |
 * | Pin thumbnail | P on a node |
 * | Nudge selection | arrows (Shift = 10×) |
 * | Focus next/previous node, port | Tab-free arrows on the canvas, `[` / `]` ports |
 * | Undo / redo | shell (Mod+Z / Mod+Shift+Z): engine `undo`/`redo` |
 *
 * Every action has a label and an `enabled` reason, so disabled actions say
 * why (read-only linked graph, show lock, nothing selected).
 *
 * Owner: canvas agent.
 */

import {
  copyFragment,
  deleteEdits,
  type EntityId,
  type GraphDoc,
  graphPointer,
  type GraphRead,
  type GraphTarget,
  type LocalEdit,
  newUlid,
  paramPortType,
  parsePortTypeSpec,
  type PortType,
  readGraphAt,
  specDefault,
  pasteEdits,
  type GraphFragment,
  SUBGRAPH_NODE_TYPE,
  builtinCatalogue,
} from '@/model';
import { hasPermission, type ShellServices, type UiAction } from '@/shell';

import { graphApiFor } from '../graphApi';
import { GRAPH_FEATURES, hasGraphFeature } from '../graphFeatures';
import { perfHubFor } from '../perf/perfStore';
import { type GraphEditorStore } from '../graphEditorStore';
import { instanceJson } from '../panels/graphNavigation';
import { createFragmentClipboard, type FragmentClipboard } from './clipboard';
import { applyGraphEdits, sendGraphOps } from './graphEdits';

/** Requests the canvas performs (it owns geometry and the viewport size). */
export type GraphEvent =
  | { readonly t: 'frame'; readonly what: 'all' | 'selection' }
  /** Return keyboard focus to the canvas (after the palette closes, after entering a subgraph). */
  | { readonly t: 'focus' }
  /** Open the add-node palette at a free spot near the view centre (keyboard / command palette). */
  | { readonly t: 'add-node' }
  /** Pan (zoom kept when it fits) so a node just created or jumped to is fully on screen. */
  | { readonly t: 'reveal'; readonly node: string };

type Listener = (ev: GraphEvent) => void;
const channels = new WeakMap<GraphEditorStore, Set<Listener>>();

/** Subscribes to the store's event channel (the canvas listens). */
export function onGraphEvent(store: GraphEditorStore, listener: Listener): () => void {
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

export function emitGraphEvent(store: GraphEditorStore, ev: GraphEvent): void {
  for (const l of channels.get(store) ?? []) l(ev);
}

/** Paste/duplicate offset from the source (world px). */
export const DUPLICATE_OFFSET = 32;

/** The editor's current graph, as viewed (mirror ⊕ pending). */
export interface GraphContext {
  readonly target: GraphTarget;
  readonly read: GraphRead;
  /** The document graph edits are expressed against. */
  readonly outer: GraphDoc;
}

export function currentGraph(services: ShellServices, store: GraphEditorStore): GraphContext | null {
  const target = store.getState().target;
  if (target === null) return null;
  const view = services.store.getState().doc.view;
  const read = readGraphAt(view, target);
  const outer = readGraphAt(view, { root: target.root, chain: [] });
  if (read === null || outer === null) return null;
  return { target, read, outer: outer.graph };
}

/** Why edits are refused right now (null when allowed): read-only target, Show mode, show lock. */
export function editBlock(services: ShellServices, store: GraphEditorStore): string | null {
  const st = services.store.getState();
  if (st.ui.mode === 'show') return 'Show mode: graph structure and stored params are edited in Edit mode.';
  const locked = (st.status.engine?.show_lock ?? null) !== null;
  if (locked && !hasPermission(st.conn.session?.permissions ?? [], 'show_lock'))
    return 'The show is locked: edits are refused until an admin unlocks it.';
  return store.getState().readOnlyReason;
}

/**
 * The type of a port for planning (delete with reconnect): the resolved type
 * from `graph.types` when the engine reported it, else the declared spec's
 * default.
 */
export function portTypeResolver(
  services: ShellServices,
  store: GraphEditorStore,
  graph: GraphDoc,
): (node: EntityId, dir: 'in' | 'out', port: string) => PortType | null {
  const target = store.getState().target;
  const types =
    target === null || target.chain.length > 0
      ? null
      : graphApiFor(services).types.read(target.root, instanceJson(store.getState().focusedInstance));
  const catalogue = builtinCatalogue();
  return (node, dir, port) => {
    const resolved = types?.get(node, dir, port)?.type;
    if (resolved !== undefined && resolved !== null) return resolved;
    const n = graph.nodes.get(node);
    const d = n === undefined ? undefined : catalogue.get(n.ty);
    if (d === undefined) return null;
    const decl = (dir === 'out' ? d.outputs : d.inputs).find((p) => p.key === port);
    if (decl !== undefined) {
      const spec = parsePortTypeSpec(decl.type);
      return spec === null ? null : specDefault(spec);
    }
    const param = dir === 'in' ? d.params.find((p) => p.key === port) : undefined;
    return param === undefined ? null : paramPortType(param.spec);
  };
}

/** Edits that duplicate `nodes` of `graph` at `+offset` (internal edges kept); the new ids become the selection. */
export function duplicateEdits(
  graph: GraphDoc,
  nodes: readonly EntityId[],
  dx: number,
  dy: number,
): { readonly edits: readonly LocalEdit[]; readonly nodes: readonly EntityId[] } {
  const fragment = copyFragment(graph, nodes);
  let minX = Number.POSITIVE_INFINITY;
  let minY = Number.POSITIVE_INFINITY;
  for (const id of nodes) {
    const n = graph.nodes.get(id);
    if (n === undefined) continue;
    minX = Math.min(minX, n.pos[0]);
    minY = Math.min(minY, n.pos[1]);
  }
  if (!Number.isFinite(minX)) return { edits: [], nodes: [] };
  return pasteEdits(fragment, [minX + dx, minY + dy], newUlid);
}

function plural(n: number, noun: string): string {
  return n === 1 ? `1 ${noun}` : `${String(n)} ${noun}s`;
}

/** Registers the graph actions; returns the disposer. */
export function registerGraphActions(
  services: ShellServices,
  store: GraphEditorStore,
  clipboard: FragmentClipboard = createFragmentClipboard(),
): () => void {
  const scope = 'content' as const;
  const sel = () => store.getState().selection;
  const hasGraph = (): boolean => currentGraph(services, store) !== null;
  const canEdit = (): boolean => hasGraph() && editBlock(services, store) === null;
  const hasSelection = (): boolean => sel().nodes.size > 0;
  /** Server-derived structural ops (group, explode) inside an inline subgraph need `graph.at.v1` (M1c-C1 X1). */
  const editableHere = (t: GraphTarget | null): boolean =>
    t !== null && (t.chain.length === 0 || hasGraphFeature(services, GRAPH_FEATURES.at));
  const refuse = (): boolean => {
    const reason = editBlock(services, store);
    if (reason === null) return false;
    services.toasts.push({ severity: 'info', message: reason, key: 'graph:readonly' });
    return true;
  };

  const send = async (ctx: GraphContext, edits: readonly LocalEdit[], label: string): Promise<boolean> => {
    const ok = await applyGraphEdits(services, ctx.target, ctx.outer, edits, label);
    if (ok) {
      const touched = edits.flatMap((e) =>
        e.kind === 'move_nodes' ? e.moves.map((m) => m.node) : e.kind === 'set_bypass' ? [e.node] : [],
      );
      if (touched.length > 0) store.getState().noteEdited(touched, Date.now());
    }
    return ok;
  };

  const remove = async (reconnect: boolean): Promise<void> => {
    const ctx = currentGraph(services, store);
    if (ctx === null) return;
    const s = sel();
    if (s.nodes.size === 0 && s.edges.size === 0) {
      // Backspace at an empty selection leaves the subgraph (07 §8.5).
      if (ctx.target.chain.length > 0) store.getState().exitTo(ctx.target.chain.length - 1);
      return;
    }
    if (refuse()) return;
    const nodeEdits = deleteEdits(ctx.read.graph, [...s.nodes], {
      reconnect,
      mint: newUlid,
      typeOf: portTypeResolver(services, store, ctx.read.graph),
    });
    // Edges of removed nodes go with them; other selected edges are disconnected.
    const edgeEdits: LocalEdit[] = [...s.edges]
      .filter((id) => {
        const e = ctx.read.graph.edges.get(id);
        return e !== undefined && !s.nodes.has(e.from.node) && !s.nodes.has(e.to.node);
      })
      .map((edge) => ({ kind: 'disconnect', edge }));
    const edits = [...nodeEdits, ...edgeEdits];
    if (edits.length === 0) return;
    const label =
      s.nodes.size > 0
        ? `${reconnect ? 'Delete and reconnect' : 'Delete'} ${plural(s.nodes.size, 'node')}`
        : edgeEdits.length === 1
          ? 'Disconnect'
          : `Disconnect ${String(edgeEdits.length)} wires`;
    if (await send(ctx, edits, label)) store.getState().clearSelection();
  };

  const copy = async (): Promise<GraphFragment | null> => {
    const ctx = currentGraph(services, store);
    if (ctx === null || sel().nodes.size === 0) return null;
    const fragment = copyFragment(ctx.read.graph, [...sel().nodes]);
    await clipboard.write(fragment);
    return fragment;
  };

  const pasteAt = async (fragment: GraphFragment, at: readonly [number, number], label: string): Promise<void> => {
    const ctx = currentGraph(services, store);
    if (ctx === null || refuse()) return;
    const { edits, nodes } = pasteEdits(fragment, at, newUlid);
    if (edits.length === 0) return;
    if (await send(ctx, edits, label)) store.getState().select({ nodes }, 'replace');
  };

  const viewportCentre = (): readonly [number, number] => {
    const { viewport, viewportSize } = store.getState();
    return [viewport.x + viewportSize.w / 2 / viewport.zoom, viewport.y + viewportSize.h / 2 / viewport.zoom];
  };

  const primaryHost = (): { readonly ctx: GraphContext; readonly node: EntityId } | null => {
    const ctx = currentGraph(services, store);
    const node = sel().primary;
    if (ctx === null || node === null) return null;
    const n = ctx.read.graph.nodes.get(node);
    return n?.subgraph === null || n === undefined ? null : { ctx, node };
  };

  const actions: UiAction[] = [
    {
      id: 'graph.addNode',
      label: 'Add node…',
      group: 'graph',
      scope,
      keywords: ['palette', 'create', 'insert', 'node'],
      when: canEdit,
      run: () => {
        emitGraphEvent(store, { t: 'add-node' });
      },
    },
    {
      id: 'graph.delete',
      label: 'Delete selection',
      group: 'graph',
      scope,
      keywords: ['remove', 'node', 'wire'],
      defaultKeys: ['Delete', 'Backspace'],
      when: () =>
        hasGraph() && (hasSelection() || sel().edges.size > 0 || (store.getState().target?.chain.length ?? 0) > 0),
      run: () => remove(false),
    },
    {
      id: 'graph.deleteReconnect',
      label: 'Delete and reconnect',
      group: 'graph',
      scope,
      keywords: ['remove', 'bridge', 'heal'],
      defaultKeys: ['Mod+Backspace'],
      when: () => hasGraph() && hasSelection(),
      run: () => remove(true),
    },
    {
      id: 'graph.copy',
      label: 'Copy nodes',
      group: 'graph',
      scope,
      defaultKeys: ['Mod+C'],
      when: () => hasGraph() && hasSelection(),
      run: async () => {
        await copy();
      },
    },
    {
      id: 'graph.cut',
      label: 'Cut nodes',
      group: 'graph',
      scope,
      defaultKeys: ['Mod+X'],
      when: () => canEdit() && hasSelection(),
      run: async () => {
        if (refuse()) return;
        if ((await copy()) !== null) await remove(false);
      },
    },
    {
      id: 'graph.paste',
      label: 'Paste nodes',
      group: 'graph',
      scope,
      defaultKeys: ['Mod+V'],
      when: canEdit,
      run: async () => {
        const fragment = await clipboard.read();
        if (fragment === null) {
          services.toasts.push({
            severity: 'info',
            message: 'Nothing to paste: copy nodes first.',
            key: 'graph:paste',
          });
          return;
        }
        const [cx, cy] = viewportCentre();
        await pasteAt(fragment, [cx - 108, cy - 60], `Paste ${plural(fragment.nodes.length, 'node')}`);
      },
    },
    {
      id: 'graph.duplicate',
      label: 'Duplicate nodes',
      group: 'graph',
      scope,
      defaultKeys: ['Mod+D'],
      when: () => canEdit() && hasSelection(),
      run: async () => {
        const ctx = currentGraph(services, store);
        if (ctx === null || refuse()) return;
        const { edits, nodes } = duplicateEdits(ctx.read.graph, [...sel().nodes], DUPLICATE_OFFSET, DUPLICATE_OFFSET);
        if (edits.length === 0) return;
        if (await send(ctx, edits, `Duplicate ${plural(nodes.length, 'node')}`))
          store.getState().select({ nodes }, 'replace');
      },
    },
    {
      id: 'graph.selectAll',
      label: 'Select all nodes',
      group: 'graph',
      scope,
      defaultKeys: ['Mod+A'],
      when: hasGraph,
      run: () => {
        const ctx = currentGraph(services, store);
        if (ctx !== null) store.getState().select({ nodes: [...ctx.read.graph.nodes.keys()], edges: [] }, 'replace');
      },
    },
    {
      id: 'graph.selectNone',
      label: 'Select none / exit subgraph',
      group: 'graph',
      scope,
      defaultKeys: ['Escape'],
      when: hasGraph,
      run: () => {
        const st = store.getState();
        if (st.palette.open) st.closePalette();
        else if (st.interaction.kind !== 'idle') st.setInteraction({ kind: 'idle' });
        else if (st.selection.nodes.size > 0 || st.selection.edges.size > 0) st.clearSelection();
        else if (st.target !== null && st.target.chain.length > 0) st.exitTo(st.target.chain.length - 1);
      },
    },
    {
      id: 'graph.bypass',
      label: 'Toggle bypass',
      group: 'graph',
      scope,
      keywords: ['mute', 'disable', 'enable'],
      defaultKeys: ['B'],
      when: () => canEdit() && hasSelection(),
      run: async () => {
        const ctx = currentGraph(services, store);
        if (ctx === null || refuse()) return;
        const nodes = [...sel().nodes].map((id) => ctx.read.graph.nodes.get(id)).filter((n) => n !== undefined);
        if (nodes.length === 0) return;
        // Mixed selections all become bypassed; an all-bypassed selection is enabled again.
        const bypass = !nodes.every((n) => n.bypass);
        const edits: LocalEdit[] = nodes.map((n) => ({ kind: 'set_bypass', node: n.id, bypass }));
        await send(
          ctx,
          edits,
          bypass ? `Bypass ${plural(nodes.length, 'node')}` : `Enable ${plural(nodes.length, 'node')}`,
        );
      },
    },
    {
      id: 'graph.frameSelection',
      label: 'Frame selection',
      group: 'graph',
      scope,
      keywords: ['zoom', 'fit', 'focus'],
      defaultKeys: ['F'],
      when: () => hasGraph() && hasSelection(),
      run: () => {
        emitGraphEvent(store, { t: 'frame', what: 'selection' });
      },
    },
    {
      id: 'graph.frameAll',
      label: 'Frame all nodes',
      group: 'graph',
      scope,
      keywords: ['zoom', 'fit', 'home'],
      defaultKeys: ['Shift+F', 'Home'],
      when: hasGraph,
      run: () => {
        emitGraphEvent(store, { t: 'frame', what: 'all' });
      },
    },
    {
      id: 'graph.group',
      label: 'Group into subgraph',
      group: 'graph',
      scope,
      keywords: ['subgraph', 'collapse', 'nest'],
      defaultKeys: ['Mod+G'],
      when: () => canEdit() && hasSelection() && editableHere(store.getState().target),
      run: async () => {
        const ctx = currentGraph(services, store);
        if (ctx === null || refuse()) return;
        const host = newUlid();
        const nodes = [...sel().nodes];
        const ok = await sendGraphOps(
          services,
          [{ op: 'group_into_subgraph', graph: ctx.target.root, nodes, host, name: 'Group' }],
          `Group ${plural(nodes.length, 'node')}`,
          graphPointer(ctx.target),
          ctx.target.chain,
        );
        if (ok) store.getState().select({ nodes: [host] }, 'replace', host);
      },
    },
    {
      id: 'graph.explode',
      label: 'Explode subgraph',
      group: 'graph',
      scope,
      keywords: ['ungroup', 'inline', 'flatten'],
      defaultKeys: ['Mod+Shift+G'],
      when: () => {
        const h = primaryHost();
        return h !== null && editableHere(h.ctx.target) && editBlock(services, store) === null;
      },
      run: async () => {
        const h = primaryHost();
        if (h === null || refuse()) return;
        const ok = await sendGraphOps(
          services,
          [{ op: 'explode_subgraph', graph: h.ctx.target.root, node: h.node }],
          'Explode subgraph',
          graphPointer(h.ctx.target),
          h.ctx.target.chain,
        );
        if (ok) store.getState().clearSelection();
      },
    },
    {
      id: 'graph.enterSubgraph',
      label: 'Enter subgraph',
      group: 'graph',
      scope,
      keywords: ['open', 'inside', 'nested'],
      when: () => primaryHost() !== null,
      run: () => {
        const h = primaryHost();
        if (h === null) return;
        enterHost(services, store, h.ctx.read.graph, h.node);
      },
    },
    {
      id: 'graph.exitSubgraph',
      label: 'Exit subgraph',
      group: 'graph',
      scope,
      keywords: ['up', 'parent', 'back'],
      when: () => (store.getState().target?.chain.length ?? 0) > 0,
      run: () => {
        const t = store.getState().target;
        if (t !== null && t.chain.length > 0) store.getState().exitTo(t.chain.length - 1);
      },
    },
    {
      id: 'graph.toggleMinimap',
      label: 'Toggle minimap',
      group: 'graph',
      scope,
      defaultKeys: ['M'],
      when: hasGraph,
      run: () => {
        store.getState().toggle('showMinimap');
      },
    },
    {
      id: 'graph.toggleSnap',
      label: 'Toggle snapping',
      group: 'graph',
      scope,
      keywords: ['grid', 'align'],
      defaultKeys: ['Shift+S'],
      when: hasGraph,
      run: () => {
        store.getState().toggle('snap');
      },
    },
    {
      id: 'graph.pinThumbnail',
      label: 'Pin thumbnail',
      group: 'graph',
      scope,
      keywords: ['preview', 'tap', 'keep'],
      // `P` is the perf overlay (07 §8.8 R9, M1c-C1 X5).
      defaultKeys: ['Shift+P'],
      when: () => hasGraph() && sel().primary !== null,
      run: () => {
        const node = sel().primary;
        if (node !== null) store.getState().togglePinned(node);
      },
    },
    {
      id: 'graph.togglePerf',
      label: 'Toggle perf overlay',
      group: 'graph',
      scope,
      keywords: ['performance', 'telemetry', 'cost', 'ms', 'profile'],
      defaultKeys: ['P'],
      when: () => hasGraph() && hasGraphFeature(services, GRAPH_FEATURES.telemetryFrames),
      run: () => {
        perfHubFor(services).toggle();
      },
    },
  ];
  const offs = actions.map((a) => services.registry.register(a));
  return () => {
    for (const off of offs) off();
  };
}

/** Enters a subgraph host: inline → breadcrumb push; linked → the library graph, read-only until "Edit library…". */
export function enterHost(services: ShellServices, store: GraphEditorStore, graph: GraphDoc, host: EntityId): void {
  const n = graph.nodes.get(host);
  if (n?.subgraph === null || n === undefined) return;
  if (n.subgraph.kind === 'inline') store.getState().enter(host);
  else {
    const library = n.subgraph.library;
    const exists = readGraphAt(services.store.getState().doc.view, { root: library, chain: [] }) !== null;
    if (!exists) {
      services.toasts.push({ severity: 'warn', message: `Library graph ${library} is missing.`, key: 'graph:library' });
      return;
    }
    store
      .getState()
      .open(
        { root: library, chain: [] },
        { readOnlyReason: 'Linked library graph: edits change every instance. Use "Edit library…" to edit it.' },
      );
  }
  emitGraphEvent(store, { t: 'focus' });
}

/** True when the node type is a subgraph host type (the card shows "enter"). */
export function isSubgraphType(ty: string): boolean {
  return ty === SUBGRAPH_NODE_TYPE;
}
