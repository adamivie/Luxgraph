/**
 * Node palette overlay (07 §8.2): a floating glass popover at the cursor with
 * a search field (combobox), category tabs from `CATEGORY_ORDER`, and a
 * results listbox. Each row: category colour chip, label with match
 * highlights, port signature (`Field·Color → Frame`), the drop-class badge
 * when opened from a wire (`=`, `↑`, converter glyph, explicit converter),
 * and the node's doc line. The active row drives the ghost preview on the
 * canvas (`usePaletteGhost` → `GhostNode`). Enter creates + wires (one
 * envelope: `add_node` + `connect`, an explicit converter node in between
 * when the types need one); Shift+Enter creates without wiring; dragging a
 * row onto the canvas hands the type over as `NODE_TYPE_MIME`.
 *
 * "New shader node" templates (Field / Pixel / Image, M1c B3) join the hits
 * through `useCatalogueWithTemplates` (`../shader/templateHits.ts`): Enter
 * sends `add_shader_node` (+ wiring) and focuses the new node's code editor.
 *
 * ARIA: combobox + listbox pattern (APG), `aria-activedescendant`.
 *
 * Owner: panels agent.
 */

import { type KeyboardEvent, type ReactElement, type ReactNode, useEffect, useId, useMemo, useRef } from 'react';

import {
  CATEGORY_LABELS,
  CATEGORY_ORDER,
  chainGlyph,
  type DropClass,
  type EntityId,
  type Frecency,
  type GraphKind,
  type GraphTarget,
  type Json,
  type LocalEdit,
  newUlid,
  type NodeCatalogue,
  type NodeCategory,
  type NodeDescriptor,
  type NodeSearchHit,
  type NodeSearchQuery,
  nodeJson,
  paramPortType,
  parsePortTypeSpec,
  type PortKeyDoc,
  type PortTypeSpec,
  portSignature,
  type ResolvedTypes,
  searchNodes,
  SUBGRAPH_NODE_TYPE,
  firstSentence,
} from '@/model';
import { type Prefs, type ShellServices, useServices } from '@/shell';

import { cardSize } from '../canvas/placement';
import { emitGraphEvent } from '../commands/graphActions';
import { type PaletteState, type PortEnd } from '../graphEditorStore';
import { graphStoreFor, useGraphEditor, useGraphRead, useResolvedTypes } from '../graphContext';
import { nodePresetLibraryFor } from '../inspector/NodePresetsMenu';
import { isTemplateType, sendTemplateCreation } from '../shader/createFromTemplate';
import { requestShaderFocus } from '../shader/focusRequest';
import { useCatalogueWithTemplates } from '../shader/templateHits';
import { accentStyle, categoryLook } from './categoryLook';
import { sendEdits, useEditBlock } from './editAccess';
import { type GhostNodeProps } from './GhostNode';
import * as css from './graphPanels.css';

export interface NodePaletteProps {
  readonly catalogue: NodeCatalogue;
  readonly context: GraphKind;
  /** Library graphs offered as subgraph hits. */
  readonly libraries: readonly { readonly id: string; readonly name: string }[];
}

/** Drag payload of a palette row (the canvas creates the node at the drop point). */
export const NODE_TYPE_MIME = 'application/x-luxgraph-node-type';
/** Results shown (the list scrolls; search narrows). */
export const PALETTE_MAX_HITS = 60;
export const FRECENCY_PREF = 'graph.paletteFrecency';
const FRECENCY_HALF_LIFE_MS = 7 * 24 * 3600 * 1000;
const PALETTE_W = 400;
const PALETTE_H = 460;

// ------------------------------------------------------------------ frecency

interface FrecencyEntry {
  readonly n: number;
  readonly at: number;
}

function parseFrecency(raw: unknown): Readonly<Record<string, FrecencyEntry>> | undefined {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return undefined;
  const out: Record<string, FrecencyEntry> = {};
  for (const [k, v] of Object.entries(raw as Readonly<Record<string, unknown>>)) {
    const e = v as { readonly n?: unknown; readonly at?: unknown } | null;
    if (typeof e?.n === 'number' && typeof e.at === 'number') out[k] = { n: e.n, at: e.at };
  }
  return out;
}

/** Recently / frequently created types from the prefs (half-life one week). */
export function prefsFrecency(prefs: Prefs, now: () => number = Date.now): Frecency & { note: (ty: string) => void } {
  const read = (): Readonly<Record<string, FrecencyEntry>> => prefs.get(FRECENCY_PREF, parseFrecency, {});
  return {
    score: (ty) => {
      const e = read()[ty];
      if (e === undefined) return 0;
      return (e.n / (e.n + 4)) * Math.pow(0.5, (now() - e.at) / FRECENCY_HALF_LIFE_MS);
    },
    note: (ty) => {
      const all = read();
      prefs.set(FRECENCY_PREF, { ...all, [ty]: { n: (all[ty]?.n ?? 0) + 1, at: now() } });
    },
  };
}

// ------------------------------------------------------------------ search plumbing

/** The `fromPort` of a palette opened from a wire: the port's resolved type, else its declared spec. */
export function wireFrom(
  fromPort: PortEnd | null,
  graph: { readonly nodes: ReadonlyMap<EntityId, { readonly ty: string }> } | null,
  catalogue: NodeCatalogue,
  types: ResolvedTypes | null,
): NodeSearchQuery['fromPort'] {
  if (fromPort === null || graph === null) return undefined;
  const node = graph.nodes.get(fromPort.node);
  const d = node === undefined ? undefined : catalogue.get(node.ty);
  if (d === undefined) return undefined;
  const { dir, key } = fromPort.port;
  if (dir === 'param') {
    const p = d.params.find((x) => x.key === key);
    const t = p === undefined ? null : paramPortType(p.spec);
    return t === null ? undefined : { type: { kind: 'exact', type: t }, direction: 'in' };
  }
  const resolved = types?.get(fromPort.node, dir, key)?.type ?? null;
  if (resolved !== null) return { type: { kind: 'exact', type: resolved }, direction: dir };
  const port = (dir === 'out' ? d.outputs : d.inputs).find((p) => p.key === key);
  const spec: PortTypeSpec | null = port === undefined ? null : parsePortTypeSpec(port.type);
  return spec === null ? undefined : { type: spec, direction: dir };
}

/**
 * The palette's `fromPort` in the graph being edited. Inside an inline subgraph the palette wires
 * from the selected port as it does at the root (the edits go to the subgraph's path); the
 * engine's resolved types cover the document root only, so there the ports' declared types rank
 * the hits.
 */
export function paletteWireFrom(
  target: GraphTarget | null,
  fromPort: PortEnd | null,
  graph: { readonly nodes: ReadonlyMap<EntityId, { readonly ty: string }> } | null,
  catalogue: NodeCatalogue,
  types: ResolvedTypes | null,
): NodeSearchQuery['fromPort'] {
  const inSubgraph = target !== null && target.chain.length > 0;
  return wireFrom(fromPort, graph, catalogue, inSubgraph ? null : types);
}

/** Category filter typed as `cat:` prefix-free text: the palette tabs set it. */
function categoryOfQuery(text: string): { readonly text: string; readonly category: NodeCategory | null } {
  const m = /^#(\w+)\s*(.*)$/.exec(text);
  if (m === null) return { text, category: null };
  const cat = CATEGORY_ORDER.find((c) => c.toLowerCase().startsWith((m[1] ?? '').toLowerCase()));
  return cat === undefined ? { text, category: null } : { text: m[2] ?? '', category: cat };
}

/** The palette's ranked hits for the store's current palette state (shared by the overlay and the ghost). */
export function usePaletteHits(
  given: NodeCatalogue,
  context: GraphKind,
  libraries: readonly { readonly id: string; readonly name: string }[],
): {
  readonly hits: readonly NodeSearchHit[];
  /** The catalogue the hits come from (the given one plus the shader templates when offered). */
  readonly catalogue: NodeCatalogue;
  readonly palette: PaletteState;
  readonly category: NodeCategory | null;
  /** No node takes the wire for this text: the hits are added without one. */
  readonly unwired: boolean;
} {
  const services = useServices();
  const palette = useGraphEditor((s) => s.palette);
  const target = useGraphEditor((s) => s.target);
  const catalogue = useCatalogueWithTemplates(given, target, context);
  const graph = useGraphRead(target)?.graph ?? null;
  const types = useResolvedTypes(target?.root ?? null);
  const presets = useMemo(() => nodePresetLibraryFor(services), [services]);
  const frecency = useMemo(() => prefsFrecency(services.prefs), [services]);
  const q = categoryOfQuery(palette.query);
  const fromPort = paletteWireFrom(target, palette.fromPort, graph, catalogue, types);
  const hits = useMemo(() => {
    if (!palette.open) return { list: [], unwired: false };
    const presetSources = catalogue.all.flatMap((d) =>
      presets.list(d.ty).map((p) => ({ id: p.id, name: p.name, ty: p.ty })),
    );
    const run = (port: NodeSearchQuery['fromPort']): readonly NodeSearchHit[] =>
      searchNodes(
        catalogue,
        { text: q.text, context, category: q.category, ...(port === undefined ? {} : { fromPort: port }) },
        { frecency, libraries, presets: presetSources },
      ).slice(0, PALETTE_MAX_HITS);
    const wired = run(fromPort);
    // A typed search that nothing wireable matches still finds the node (added unwired), the way
    // TouchDesigner and ComfyUI let you drop any operator and wire it later.
    if (wired.length > 0 || fromPort === undefined || q.text.trim() === '') return { list: wired, unwired: false };
    return { list: run(undefined), unwired: true };
  }, [palette.open, catalogue, q.text, q.category, context, fromPort, frecency, libraries, presets]);
  return { hits: hits.list, catalogue, palette, category: q.category, unwired: hits.unwired };
}

/** Ghost preview of the active palette row (null while closed / nothing matches), for the canvas world layer. */
export function usePaletteGhost(
  catalogue: NodeCatalogue,
  context: GraphKind,
  libraries: readonly { readonly id: string; readonly name: string }[],
  anchorOf: (end: PortEnd) => readonly [number, number] | null,
): GhostNodeProps | null {
  const { hits, palette, catalogue: cat } = usePaletteHits(catalogue, context, libraries);
  const hit = hits[Math.min(palette.active, hits.length - 1)];
  if (!palette.open || hit === undefined) return null;
  const d = descriptorOf(hit, cat);
  if (d === undefined) return null;
  const from = palette.fromPort === null ? null : anchorOf(palette.fromPort);
  return {
    descriptor: d,
    at: placedAt(palette, d),
    wire: from === null || hit.drop === undefined ? null : { from, drop: hit.drop },
  };
}

/** Where a card of `descriptor` lands: the palette's placement for its real size, else `palette.at`. */
export function placedAt(palette: PaletteState, descriptor: NodeDescriptor | undefined): readonly [number, number] {
  return palette.place === null || descriptor === undefined ? palette.at : palette.place(cardSize(descriptor));
}

function descriptorOf(hit: NodeSearchHit, catalogue: NodeCatalogue): NodeDescriptor | undefined {
  switch (hit.hit.kind) {
    case 'node':
    case 'node_preset':
      return catalogue.get(hit.hit.ty);
    case 'library':
      return catalogue.get(SUBGRAPH_NODE_TYPE);
  }
}

// ------------------------------------------------------------------ creation

function portOf(dir: 'in' | 'out', key: string): PortKeyDoc {
  return { dir, key };
}

/**
 * Edits that create the hit at `at` and (when `wire`) connect it to
 * `fromPort` through its best port, with the explicit converter node in
 * between when the drop needs one. Returns the new node's id.
 */
export function creationEdits(args: {
  readonly hit: NodeSearchHit;
  readonly catalogue: NodeCatalogue;
  readonly at: readonly [number, number];
  readonly fromPort: PortEnd | null;
  readonly wire: boolean;
  readonly presetValues?: Readonly<Record<string, Json | null>>;
  readonly mint?: () => EntityId;
}): { readonly node: EntityId; readonly edits: readonly LocalEdit[]; readonly ty: string } | null {
  const mint = args.mint ?? newUlid;
  const { hit, catalogue, at } = args;
  const id = mint();
  let node: Json;
  let ty: string;
  if (hit.hit.kind === 'library') {
    ty = SUBGRAPH_NODE_TYPE;
    const base = nodeJson({ id, ty, pos: [at[0], at[1]], label: hit.hit.name }) as Readonly<Record<string, Json>>;
    node = { ...base, subgraph: { Linked: { library: hit.hit.graph } } };
  } else {
    ty = hit.hit.ty;
    const params = Object.fromEntries(
      Object.entries(args.presetValues ?? {}).filter((e): e is [string, Json] => e[1] !== null),
    );
    node = nodeJson({ id, ty, pos: [at[0], at[1]], params });
  }
  const edits: LocalEdit[] = [{ kind: 'add_node', node }];
  const from = args.fromPort;
  const drop: DropClass | undefined = hit.drop;
  if (args.wire && from !== null && hit.portKey !== undefined && drop !== undefined && drop.kind !== 'none') {
    const fromIsOut = from.port.dir === 'out';
    const mine = portOf(fromIsOut ? 'in' : 'out', hit.portKey);
    const src = fromIsOut ? { node: from.node, port: from.port } : { node: id, port: mine };
    const dst = fromIsOut ? { node: id, port: mine } : { node: from.node, port: from.port };
    if (drop.kind === 'explicit') {
      if (catalogue.get(drop.nodeType) === undefined) return null;
      const conv = mint();
      const mid: [number, number] = [at[0] - 140, at[1]];
      edits.push(
        { kind: 'add_node', node: nodeJson({ id: conv, ty: drop.nodeType, pos: mid }) },
        { kind: 'connect', edge: { id: mint(), from: src, to: { node: conv, port: portOf('in', drop.inPort) } } },
        { kind: 'connect', edge: { id: mint(), from: { node: conv, port: portOf('out', drop.outPort) }, to: dst } },
      );
    } else {
      edits.push({ kind: 'connect', edge: { id: mint(), from: src, to: dst } });
    }
  }
  return { node: id, edits, ty };
}

async function createHit(
  services: ShellServices,
  target: GraphTarget,
  catalogue: NodeCatalogue,
  hit: NodeSearchHit,
  palette: PaletteState,
  wire: boolean,
): Promise<void> {
  const h = hit.hit;
  const presetValues =
    h.kind === 'node_preset'
      ? nodePresetLibraryFor(services)
          .list(h.ty)
          .find((p) => p.id === h.preset)?.values
      : undefined;
  const made = creationEdits({
    hit,
    catalogue,
    at: placedAt(palette, descriptorOf(hit, catalogue)),
    fromPort: palette.fromPort,
    wire,
    ...(presetValues === undefined ? {} : { presetValues }),
  });
  const store = graphStoreFor(services);
  store.getState().closePalette();
  emitGraphEvent(store, { t: 'focus' });
  if (made === null) return;
  const template = isTemplateType(made.ty);
  const label = catalogue.get(made.ty)?.label ?? made.ty;
  const ok = template
    ? await sendTemplateCreation(services, target, made.ty, made.node, made.edits)
    : await sendEdits(services, target, made.edits, `Add ${label}`);
  if (!ok) return;
  prefsFrecency(services.prefs).note(made.ty);
  store.getState().select({ nodes: [made.node] }, 'replace', made.node);
  store.getState().noteEdited([made.node], performance.now());
  emitGraphEvent(store, { t: 'reveal', node: made.node });
  if (template) requestShaderFocus(services, made.node);
}

// ------------------------------------------------------------------ view

function Highlighted({
  text,
  ranges,
}: {
  readonly text: string;
  readonly ranges: readonly (readonly [number, number])[];
}) {
  const out: ReactNode[] = [];
  let at = 0;
  for (const [a, b] of ranges) {
    if (a > at) out.push(text.slice(at, a));
    out.push(
      <mark key={a} className={css.paletteMark}>
        {text.slice(a, b)}
      </mark>,
    );
    at = b;
  }
  out.push(text.slice(at));
  return <>{out}</>;
}

function DropBadge({ drop }: { readonly drop: DropClass }) {
  switch (drop.kind) {
    case 'exact':
      return (
        <span className={css.dropBadge.ok} title="Types match">
          =
        </span>
      );
    case 'promote':
      return (
        <span className={css.dropBadge.ok} title="Promoted automatically">
          ↑
        </span>
      );
    case 'auto':
      return (
        <span className={css.dropBadge.convert} title="Converted automatically">
          {chainGlyph(drop.chain)}
        </span>
      );
    case 'explicit':
      return (
        <span className={css.dropBadge.explicit} title={`Inserts ${drop.label}`}>
          + {drop.label}
        </span>
      );
    case 'none':
      return null;
  }
}

function hitLabel(
  hit: NodeSearchHit,
  catalogue: NodeCatalogue,
  presetName: (ty: string, id: string) => string,
): string {
  switch (hit.hit.kind) {
    case 'node':
      return catalogue.get(hit.hit.ty)?.label ?? hit.hit.ty;
    case 'library':
      return hit.hit.name;
    case 'node_preset':
      return `${catalogue.get(hit.hit.ty)?.label ?? hit.hit.ty}: ${presetName(hit.hit.ty, hit.hit.preset)}`;
  }
}

export function NodePalette({ catalogue: base, context, libraries }: NodePaletteProps): ReactElement | null {
  const services = useServices();
  const { hits, catalogue, palette, category, unwired } = usePaletteHits(base, context, libraries);
  const target = useGraphEditor((s) => s.target);
  const viewport = useGraphEditor((s) => s.viewport);
  const size = useGraphEditor((s) => s.viewportSize);
  const readOnly = useGraphEditor((s) => s.readOnlyReason);
  const blocked = useEditBlock(readOnly);
  const input = useRef<HTMLInputElement | null>(null);
  const listId = useId();
  const presets = nodePresetLibraryFor(services);
  const presetName = (ty: string, id: string): string => presets.list(ty).find((p) => p.id === id)?.name ?? 'preset';

  useEffect(() => {
    if (palette.open) input.current?.focus({ preventScroll: true });
  }, [palette.open]);

  if (!palette.open || target === null) return null;
  const store = graphStoreFor(services);
  const active = Math.min(palette.active, Math.max(0, hits.length - 1));
  const optionId = (i: number): string => `${listId}-o${String(i)}`;
  const fromWire = palette.fromPort !== null;

  // Screen position: at the creation point, kept on screen.
  const sx = (palette.at[0] - viewport.x) * viewport.zoom;
  const sy = (palette.at[1] - viewport.y) * viewport.zoom;
  const left = Math.max(8, Math.min(sx, size.w - PALETTE_W - 8));
  const top = Math.max(8, Math.min(sy, size.h - PALETTE_H - 8));

  const close = (): void => {
    store.getState().closePalette();
    emitGraphEvent(store, { t: 'focus' });
  };
  const create = (i: number, wire: boolean): void => {
    const hit = hits[i];
    if (hit === undefined || blocked !== null) return;
    void createHit(services, target, catalogue, hit, palette, wire);
  };
  const setCategory = (c: NodeCategory | null): void => {
    const text = categoryOfQuery(palette.query).text;
    store.getState().setPaletteQuery(c === null ? text : `#${c.toLowerCase()} ${text}`);
    store.getState().setPaletteActive(0);
    input.current?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>): void => {
    const s = store.getState();
    switch (e.key) {
      case 'ArrowDown':
        s.setPaletteActive(Math.min(hits.length - 1, active + 1));
        break;
      case 'ArrowUp':
        s.setPaletteActive(Math.max(0, active - 1));
        break;
      case 'PageDown':
        s.setPaletteActive(Math.min(hits.length - 1, active + 8));
        break;
      case 'PageUp':
        s.setPaletteActive(Math.max(0, active - 8));
        break;
      case 'Enter':
        create(active, !e.shiftKey);
        break;
      case 'Escape':
        close();
        break;
      default:
        return;
    }
    e.preventDefault();
    e.stopPropagation();
  };

  return (
    <div
      className={css.palette}
      style={{ left, top }}
      role="dialog"
      aria-label={fromWire ? 'Add a node to the wire' : 'Add node'}
      // A click on a row focuses the dialog, not the page: the blur below keeps it open.
      tabIndex={-1}
      onPointerDown={(e) => {
        e.stopPropagation();
      }}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) close();
      }}
    >
      <input
        ref={input}
        className={css.paletteSearch}
        role="combobox"
        aria-label="Search nodes"
        aria-expanded="true"
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={hits.length > 0 ? optionId(active) : undefined}
        placeholder={fromWire ? 'Nodes that fit this wire…' : 'Search nodes…'}
        value={palette.query}
        onChange={(e) => {
          store.getState().setPaletteQuery(e.target.value);
          store.getState().setPaletteActive(0);
        }}
        onKeyDown={onKeyDown}
      />
      <div className={css.paletteCats} role="group" aria-label="Categories">
        <button
          type="button"
          className={css.paletteCat}
          aria-pressed={category === null}
          onClick={() => {
            setCategory(null);
          }}
        >
          All
        </button>
        {CATEGORY_ORDER.map((c) => (
          <button
            key={c}
            type="button"
            className={css.paletteCat}
            aria-pressed={category === c}
            onClick={() => {
              setCategory(c);
            }}
          >
            {categoryLook(c).glyph} {CATEGORY_LABELS[c]}
          </button>
        ))}
      </div>
      <ul id={listId} role="listbox" aria-label="Nodes" className={css.paletteList}>
        {unwired && hits.length > 0 && (
          <li role="presentation" className={css.paletteEmpty}>
            Nothing here takes this wire; these are added unconnected.
          </li>
        )}
        {hits.length === 0 && (
          <li role="presentation" className={css.paletteEmpty}>
            {fromWire ? 'No node accepts this wire for that search.' : 'No node matches.'}
          </li>
        )}
        {hits.map((hit, i) => {
          const d = descriptorOf(hit, catalogue);
          const look = d === undefined ? null : categoryLook(d.category);
          const label = hitLabel(hit, catalogue, presetName);
          const ty = hit.hit.kind === 'library' ? hit.hit.graph : hit.hit.ty;
          return (
            <li
              key={`${hit.hit.kind}:${ty}:${hit.hit.kind === 'node_preset' ? hit.hit.preset : ''}`}
              id={optionId(i)}
              role="option"
              aria-selected={i === active}
              className={css.paletteRow}
              draggable={hit.hit.kind === 'node' && !isTemplateType(hit.hit.ty)}
              onDragStart={(e) => {
                if (hit.hit.kind === 'node' && !isTemplateType(hit.hit.ty))
                  e.dataTransfer.setData(NODE_TYPE_MIME, hit.hit.ty);
              }}
              onPointerMove={() => {
                if (i !== active) store.getState().setPaletteActive(i);
              }}
              onClick={(e) => {
                create(i, !e.shiftKey);
              }}
            >
              <span
                className={css.paletteRowChip}
                style={look === null ? undefined : accentStyle(css.accentVar, look.color)}
                aria-hidden="true"
              >
                {look?.glyph ?? '⬡'}
              </span>
              <span className={css.paletteLabel}>
                {hit.hit.kind === 'node' ? <Highlighted text={label} ranges={hit.highlights} /> : label}
                {hit.hit.kind === 'library' && <span className={css.paletteSig}> · library subgraph</span>}
                {hit.hit.kind === 'node' && isTemplateType(hit.hit.ty) && (
                  <span className={css.paletteSig}> · new shader</span>
                )}
              </span>
              <span className={css.paletteSig}>
                {hit.drop !== undefined && <DropBadge drop={hit.drop} />} {d === undefined ? '' : portSignature(d)}
              </span>
              <span className={css.paletteDoc}>{d === undefined ? '' : firstSentence(d.doc)}</span>
            </li>
          );
        })}
      </ul>
      <span className={css.paletteHint}>
        {blocked ??
          (fromWire
            ? 'Enter add + wire · Shift+Enter add only · Esc close'
            : 'Enter add · drag a row onto the canvas · Esc close')}
      </span>
    </div>
  );
}
