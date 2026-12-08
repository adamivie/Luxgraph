/**
 * Content mode (07 §6.2, §8): the node editor. Layout: breadcrumb bar
 * (owner › graph › subgraph…, graph picker), the canvas filling the centre,
 * the palette overlay, the preset pad row under the graph, the diagnostics
 * gutter, and the linked-subgraph banner. The node inspector is the shell's
 * inspector panel (contribution `{kinds: ['node'], component: NodeInspector}`).
 *
 * Opening: from a route state / reveal (`{k:'graph'}` or `{k:'node'}`), from
 * a track selected in Perform or the Browser (`{k:'track'}` → the graph it plays,
 * on that track's clip instance, `graphNavigation.ts`), or the last graph of the
 * project (prefs). Without a document: the shell's
 * empty state.
 *
 * Registered in `WORKBENCH.modes.content` only in the change that makes it
 * render for real (docs/dev/M1c-frontend.md §3.2 rule).
 *
 * Owner: canvas agent (composition); panels agent (the panels it mounts).
 */

import { type ReactElement, useEffect, useMemo, useState } from 'react';
import { useStore } from 'zustand';

import { Button } from '@/design';
import {
  existingTarget,
  graphSummaries,
  type GraphSummary,
  type GraphTarget,
  newUlid,
  nodeDisplayName,
  readGraphAt,
  targetKey,
} from '@/model';
import { parseString, useServices } from '@/shell';

import * as css from './canvas/canvas.css';
import { GraphCanvas } from './canvas/GraphCanvas';
import { editBlock, registerGraphActions } from './commands/graphActions';
import {
  graphStoreFor,
  useCatalogue,
  useTargetDiagnostics,
  useGraphEditor,
  useGraphRead,
  useResolvedTypes,
} from './graphContext';
import { type FocusedInstance } from './graphEditorStore';
import { Breadcrumb } from './panels/Breadcrumb';
import { DiagnosticsGutter } from './panels/DiagnosticsGutter';
import { hasGraph, whenDoc } from './panels/awaitDoc';
import { sendCommands, useEditBlock } from './panels/editAccess';
import { graphOfTrack, openGraphIn, ownerLabelOf } from './panels/graphNavigation';
import { GraphPicker } from './panels/GraphPicker';
import { newGraphCommand, nextGraphName } from './panels/playOnTrack';
import { PlayOnTrackDialog } from './panels/PlayOnTrackDialog';
import { NodePalette } from './panels/NodePalette';
import { projectIdOf, runNodePresetMigration } from './panels/nodePresets';
import { PresetBar } from './panels/PresetBar';
import { PerfToggle } from './perf/PerfToggle';
import { SubgraphBanner } from './panels/SubgraphBanner';

/** Prefs key of the last graph opened in this project window. */
export const LAST_GRAPH_PREF = 'graph.last';

/** The graph to open when the editor has none: shell selection, then the last graph, then the first content graph. */
export function initialGraph(
  summaries: readonly GraphSummary[],
  selected: { readonly k: string; readonly id: string; readonly graph?: string } | null,
  last: string | null,
): string | null {
  const has = (id: string | undefined): id is string => id !== undefined && summaries.some((g) => g.id === id);
  if (selected?.k === 'graph' && has(selected.id)) return selected.id;
  if (selected?.k === 'node' && has(selected.graph)) return selected.graph;
  if (last !== null && has(last)) return last;
  return (summaries.find((g) => g.kind === 'Content') ?? summaries[0])?.id ?? null;
}

/**
 * The focused-instance chip (07 §8.6): which running instance thumbnails and the inspector
 * read. The owner itself is the breadcrumb's first crumb, so the chip names the instance kind.
 */
export function instanceLabel(i: FocusedInstance): string | null {
  switch (i.kind) {
    case 'auto':
      return null;
    case 'clip':
      return 'Clip instance';
    case 'insert':
      return 'Insert instance';
  }
}

export function GraphMode(): ReactElement {
  const services = useServices();
  const store = graphStoreFor(services);
  const target = useGraphEditor((s) => s.target);
  const storeReadOnly = useGraphEditor((s) => s.readOnlyReason);
  const focused = useGraphEditor((s) => s.focusedInstance);
  const graphsView = useStore(services.store, (s) => s.doc.view['graphs']);
  const hasDoc = useStore(services.store, (s) => s.doc.rev !== null);
  const summaries = useMemo(() => graphSummaries({ graphs: graphsView }), [graphsView]);
  const read = useGraphRead(target);
  const root = target?.root ?? null;
  const catalogue = useCatalogue(root);
  const types = useResolvedTypes(root);
  const diagnostics = useTargetDiagnostics(target);
  const block = useEditBlock(storeReadOnly);
  const [picker, setPicker] = useState(false);
  const [playing, setPlaying] = useState(false);

  // Graph actions while the mode is mounted.
  useEffect(() => registerGraphActions(services, store), [services, store]);
  // X4: the one-time import of the legacy per-window node presets into the open project, as soon as it can run.
  useEffect(() => {
    let last: readonly unknown[] = [];
    const check = (): void => {
      const st = services.store.getState();
      // Re-checked when the project, the session (features, permissions), the connection, the mode or the
      // show lock changes; a run that could not happen yet (show mode, read-only) is retried then.
      const key = [
        projectIdOf(st.doc.view),
        st.conn.session,
        st.conn.state.kind,
        st.ui.mode,
        st.status.engine?.show_lock ?? null,
      ];
      if (key.length === last.length && key.every((v, i) => v === last[i])) return;
      last = key;
      void runNodePresetMigration(services);
    };
    check();
    return services.store.subscribe(check);
  }, [services]);

  // Entering Content with a track selected (picked in Perform or the Browser): edit its graph.
  useEffect(() => {
    const sel = services.ui.getState().selection;
    if (sel?.k !== 'track') return;
    const req = graphOfTrack(services.store.getState().doc.view, sel.id);
    if (req !== null && store.getState().target?.root !== req.graph) openGraphIn(services, req);
  }, [services, store]);

  // Open a graph when there is none; follow the document when the target disappears.
  useEffect(() => {
    const view = { graphs: graphsView };
    if (target === null) {
      const id = initialGraph(
        summaries,
        services.ui.getState().selection,
        services.prefs.get(LAST_GRAPH_PREF, parseString, ''),
      );
      const sel = services.ui.getState().selection;
      const track = sel?.k === 'track' ? graphOfTrack(services.store.getState().doc.view, sel.id) : null;
      if (track !== null) {
        openGraphIn(services, track);
        return;
      }
      if (id !== null) store.getState().open({ root: id, chain: [] });
      return;
    }
    const exists = existingTarget(view, target);
    if (exists === null) {
      const id = initialGraph(summaries, null, null);
      if (id === null) return;
      store.getState().open({ root: id, chain: [] });
    } else if (exists !== target) store.getState().exitTo(exists.chain.length);
  }, [target, graphsView, summaries, services, store]);

  // Remember the last root graph.
  useEffect(() => {
    if (root !== null) services.prefs.set(LAST_GRAPH_PREF, root);
  }, [root, services]);

  // Editor selection → shell selection (drives the inspector); shell → editor for nodes and graphs.
  useEffect(() => {
    const offEditor = store.subscribe((next, prev) => {
      if (next.selection === prev.selection && next.target === prev.target) return;
      const t = next.target;
      if (t === null) return;
      const p = next.selection.primary;
      const ref = p === null ? ({ k: 'graph', id: t.root } as const) : ({ k: 'node', id: p, graph: t.root } as const);
      const cur = services.ui.getState().selection;
      if (cur?.k === ref.k && cur.id === ref.id) return;
      services.ui.getState().select(ref);
    });
    const offShell = services.ui.subscribe((next, prev) => {
      const sel = next.selection;
      if (sel === prev.selection || sel === null) return;
      const st = store.getState();
      if (sel.k === 'track') {
        // A track picked in the Browser or in Perform: edit the graph it plays, on its instance.
        const req = graphOfTrack(services.store.getState().doc.view, sel.id);
        if (req !== null) openGraphIn(services, req);
        return;
      }
      if (
        sel.k === 'graph' &&
        sel.id !== st.target?.root &&
        readGraphAt(services.store.getState().doc.view, { root: sel.id, chain: [] }) !== null
      )
        st.open({ root: sel.id, chain: [] });
      else if (sel.k === 'node') {
        if (sel.graph !== st.target?.root) st.open({ root: sel.graph, chain: [] });
        if (st.selection.primary !== sel.id) store.getState().select({ nodes: [sel.id] }, 'replace', sel.id);
      }
    });
    return () => {
      offEditor();
      offShell();
    };
  }, [services, store]);

  const names = useMemo(() => crumbNames(graphsView, target), [graphsView, target]);
  const linkedHost = useLinkedHost(target, storeReadOnly);

  if (!hasDoc || summaries.length === 0) {
    return (
      <div className={css.mode}>
        <div className={css.modeEmpty}>
          <div className={css.modeEmptyInner}>
            <h2 className={css.modeTitle}>Content</h2>
            <span>{hasDoc ? 'This project has no graphs yet.' : 'Open or create a project to edit its graphs.'}</span>
            {hasDoc && (
              <Button
                disabled={editBlock(services, store) !== null}
                onClick={() => {
                  const id = newUlid();
                  const name = nextGraphName(summaries);
                  void sendCommands(services, [newGraphCommand(id, name, newUlid())], `New graph “${name}”`)
                    .then((ok) => ok && whenDoc(services, hasGraph(id)))
                    .then((ok) => {
                      if (ok) store.getState().open({ root: id, chain: [] });
                    });
                }}
              >
                New graph
              </Button>
            )}
          </div>
        </div>
      </div>
    );
  }

  const owner = root === null ? null : ownerLabelOf(services, root);
  return (
    <div className={css.mode}>
      <div className={css.modeHeader}>
        <h2 className={css.modeTitle}>Content</h2>
        {target !== null && (
          <Breadcrumb
            target={target}
            names={names}
            ownerLabel={owner}
            instanceChip={instanceLabel(focused)}
            readOnly={block !== null}
          />
        )}
        <span className={css.spacer} />
        {read !== null && (
          <span className={css.modeMeta}>
            {read.graph.nodes.size} {read.graph.nodes.size === 1 ? 'node' : 'nodes'} · {read.graph.edges.size}{' '}
            {read.graph.edges.size === 1 ? 'wire' : 'wires'} · {read.graph.kind}
          </span>
        )}
        {root !== null && read !== null && target?.chain.length === 0 && read.graph.kind === 'Content' && (
          <Button
            size="compact"
            aria-haspopup="dialog"
            disabled={block !== null}
            title={block ?? 'Add this graph as a clip on a track, then launch it'}
            onClick={() => {
              setPlaying(true);
            }}
          >
            Play on track…
          </Button>
        )}
        {read !== null && <PerfToggle />}
        <Button
          size="compact"
          aria-expanded={picker}
          aria-haspopup="dialog"
          onClick={() => {
            setPicker((o) => !o);
          }}
        >
          Graphs…
        </Button>
      </div>
      <div>
        {linkedHost !== null && (
          <SubgraphBanner
            host={linkedHost.host}
            library={linkedHost.library}
            disabledReason={block === storeReadOnly ? null : block}
          />
        )}
      </div>
      <div className={css.canvasArea}>
        <div className={css.canvasMain}>
          {target !== null && read !== null ? (
            <GraphCanvas
              key={targetKey(target)}
              target={target}
              read={read}
              catalogue={catalogue}
              types={target.chain.length === 0 ? types : null}
              diagnostics={diagnostics}
              readOnlyReason={block}
            />
          ) : (
            <div className={css.modeEmpty}>Loading graph…</div>
          )}
          {target !== null && read !== null && (
            <NodePalette catalogue={catalogue} context={read.graph.kind} libraries={libraries(summaries)} />
          )}
        </div>
        {target !== null && <DiagnosticsGutter target={target} diagnostics={diagnostics} />}
      </div>
      <div>
        {target !== null && read !== null && <PresetBar target={target} graph={read.graph} readOnly={block !== null} />}
      </div>
      {playing && root !== null && read !== null && (
        <PlayOnTrackDialog
          graph={root}
          graphName={read.graph.name}
          onClose={() => {
            setPlaying(false);
          }}
        />
      )}
      {picker && (
        <GraphPicker
          onClose={() => {
            setPicker(false);
          }}
        />
      )}
    </div>
  );
}

function libraries(summaries: readonly GraphSummary[]): readonly { readonly id: string; readonly name: string }[] {
  return summaries.filter((g) => g.kind === 'Library').map((g) => ({ id: g.id, name: g.name }));
}

/** Breadcrumb names: the root graph's name, then each entered host's display name. */
function crumbNames(graphs: unknown, target: GraphTarget | null): readonly string[] {
  if (target === null) return [];
  const view = { graphs };
  const out: string[] = [];
  const rootRead = readGraphAt(view, { root: target.root, chain: [] });
  out.push(rootRead?.graph.name ?? target.root);
  target.chain.forEach((host, i) => {
    const parent = readGraphAt(view, { root: target.root, chain: target.chain.slice(0, i) });
    const n = parent?.graph.nodes.get(host);
    out.push(n === undefined ? host : nodeDisplayName(n, undefined));
  });
  return out;
}

interface LinkedHost {
  readonly host: { readonly graph: string; readonly node: string };
  readonly library: { readonly id: string; readonly name: string };
}

/** Finds a document graph with a node linking the library `target` shows (the first, in id order). */
function linkedHostOf(
  graphsView: unknown,
  target: GraphTarget | null,
  readOnlyReason: string | null,
): LinkedHost | null {
  if (target === null || target.chain.length > 0 || readOnlyReason === null) return null;
  if (typeof graphsView !== 'object' || graphsView === null) return null;
  const view = { graphs: graphsView };
  const lib = readGraphAt(view, { root: target.root, chain: [] });
  if (lib === null) return null;
  for (const id of Object.keys(graphsView).sort()) {
    const r = readGraphAt(view, { root: id, chain: [] });
    if (r === null) continue;
    for (const n of r.graph.nodes.values()) {
      if (n.subgraph?.kind === 'linked' && n.subgraph.library === target.root)
        return { host: { graph: id, node: n.id }, library: { id: target.root, name: lib.graph.name } };
    }
  }
  return null;
}

/** The linked host the current library graph was opened from (banner), when the editor shows one read-only. */
function useLinkedHost(target: GraphTarget | null, readOnlyReason: string | null): LinkedHost | null {
  const services = useServices();
  const graphsView = useStore(services.store, (s) => s.doc.view['graphs']);
  return useMemo(() => linkedHostOf(graphsView, target, readOnlyReason), [graphsView, target, readOnlyReason]);
}
