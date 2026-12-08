/**
 * The node catalogue the palette, inspector and canvas read (07 §8.2): the
 * generated built-in descriptors (`@/gen/nodes`) merged with a graph's
 * registered user types (`graph.node_types`, e.g. `user.shader:<sha256>`),
 * the palette categories, and the search ranking (text × compatibility ×
 * frecency, 07 §8.2).
 *
 * Owner: panels agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import {
  NODE_DESCRIPTORS,
  type NodeCategory,
  type NodeDescriptor,
  type ParamDescriptor,
  type ParamSpec,
} from '@/gen/nodes';

import { type DropClass, type PortTypeSpec, classifyDrop, parsePortTypeSpec } from './types';
import { type GraphKind } from './doc';

/** A descriptor lookup. Built-ins are always present; user types join per graph. */
export interface NodeCatalogue {
  readonly get: (ty: string) => NodeDescriptor | undefined;
  readonly all: readonly NodeDescriptor[];
  /** Palette categories in display order, each with its descriptors sorted by label. */
  readonly categories: readonly {
    readonly category: NodeCategory;
    readonly label: string;
    readonly nodes: readonly NodeDescriptor[];
  }[];
}

/** Palette order and labels of the 02 §5.3 categories. */
export const CATEGORY_ORDER: readonly NodeCategory[] = [
  'Generator',
  'Field',
  'Topology',
  'Filter',
  'Composite',
  'Control',
  'Selection',
  'Conversion',
  'Structure',
  'Debug',
];

/** Display label of a category (palette tabs, inspector chip). */
export const CATEGORY_LABELS: Readonly<Record<NodeCategory, string>> = {
  Generator: 'Generators',
  Field: 'Fields',
  Topology: 'Topology',
  Filter: 'Filters',
  Composite: 'Composite',
  Control: 'Control',
  Selection: 'Selection',
  Conversion: 'Conversion',
  Structure: 'Structure',
  Debug: 'Debug',
};

/**
 * Types the palette never offers: compiler-internal halves of a feedback pair
 * (the compiler splits `lux.struct.feedback@1` into them) and the subgraph
 * host, which is created by grouping or as a library hit, never empty.
 */
export const PALETTE_HIDDEN: ReadonlySet<string> = new Set([
  'lux.struct.feedback_read@1',
  'lux.struct.feedback_write@1',
  'lux.struct.subgraph@1',
]);

/** Node type of a subgraph host (library hits insert it with a linked subgraph). */
export const SUBGRAPH_NODE_TYPE = 'lux.struct.subgraph@1';

function byLabel(a: NodeDescriptor, b: NodeDescriptor): number {
  return a.label.localeCompare(b.label, 'en') || a.ty.localeCompare(b.ty, 'en');
}

function makeCatalogue(descriptors: readonly NodeDescriptor[]): NodeCatalogue {
  const map = new Map<string, NodeDescriptor>();
  for (const d of descriptors) map.set(d.ty, d);
  const all = [...map.values()].sort(byLabel);
  const categories = CATEGORY_ORDER.map((category) => ({
    category,
    label: CATEGORY_LABELS[category],
    nodes: all.filter((d) => d.category === category && !PALETTE_HIDDEN.has(d.ty)),
  })).filter((c) => c.nodes.length > 0);
  return { get: (ty) => map.get(ty), all, categories };
}

let builtin: NodeCatalogue | null = null;

/** The built-in catalogue (from `NODE_DESCRIPTORS`; built once). */
export function builtinCatalogue(): NodeCatalogue {
  builtin ??= makeCatalogue(NODE_DESCRIPTORS);
  return builtin;
}

/**
 * The catalogue plus the user descriptors of `GraphNodeTypesResult.types`
 * (untrusted JSON narrowed to `NodeDescriptor`). The engine lists the built-in
 * descriptors too: an entry whose type ref the base catalogue already has is
 * skipped (a user type never replaces a built-in one). Invalid entries are
 * skipped and reported by type ref, or by index when they have none.
 */
export function withUserTypes(
  base: NodeCatalogue,
  descriptors: readonly unknown[],
): { readonly catalogue: NodeCatalogue; readonly rejected: readonly string[] } {
  if (descriptors.length === 0) return { catalogue: base, rejected: [] };
  const rejected: string[] = [];
  const extra: NodeDescriptor[] = [];
  descriptors.forEach((json, i) => {
    const known = rec(json)?.['ty'];
    if (typeof known === 'string' && base.get(known) !== undefined) return;
    const d = parseDescriptor(json);
    if (d === null) {
      const ty = rec(json)?.['ty'];
      rejected.push(typeof ty === 'string' ? ty : `#${String(i)}`);
      return;
    }
    extra.push(d);
  });
  if (extra.length === 0) return { catalogue: base, rejected };
  return { catalogue: makeCatalogue([...base.all, ...extra]), rejected };
}

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

function num(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

function numArray(v: unknown): number[] | null {
  if (!Array.isArray(v)) return null;
  const out: number[] = [];
  for (const x of v) {
    const n = num(x);
    if (n === null) return null;
    out.push(n);
  }
  return out;
}

const CATEGORIES: ReadonlySet<string> = new Set(CATEGORY_ORDER);

function isCategory(v: unknown): v is NodeCategory {
  return typeof v === 'string' && CATEGORIES.has(v);
}

function parseSpec(v: unknown): ParamSpec | null {
  const s = rec(v);
  if (s === null) return null;
  switch (s['kind']) {
    case 'float': {
      const min = num(s['min']);
      const max = num(s['max']);
      const d = num(s['default']);
      if (min === null || max === null || d === null || typeof s['unit'] !== 'string' || min > max) return null;
      return { kind: 'float', min, max, default: d, unit: s['unit'] };
    }
    case 'int': {
      const min = num(s['min']);
      const max = num(s['max']);
      const d = num(s['default']);
      if (min === null || max === null || d === null || min > max) return null;
      return { kind: 'int', min, max, default: d };
    }
    case 'bool':
      return typeof s['default'] === 'boolean' ? { kind: 'bool', default: s['default'] } : null;
    case 'enum': {
      const d = num(s['default']);
      if (!Array.isArray(s['options']) || d === null) return null;
      const options: { key: string; label: string }[] = [];
      for (const o of s['options'] as unknown[]) {
        const r = rec(o);
        if (r === null || typeof r['key'] !== 'string' || typeof r['label'] !== 'string') return null;
        options.push({ key: r['key'], label: r['label'] });
      }
      return options.length === 0 ? null : { kind: 'enum', options, default: d };
    }
    case 'color': {
      const d = numArray(s['default']);
      const alpha = num(s['alpha']);
      return d?.length !== 4 || alpha === null ? null : { kind: 'color', default: d, alpha };
    }
    case 'vec': {
      const n = num(s['n']);
      const d = numArray(s['default']);
      if (n === null || !Number.isInteger(n) || n < 2 || n > 4 || d === null || typeof s['unit'] !== 'string')
        return null;
      return { kind: 'vec', n, default: d, unit: s['unit'] };
    }
    case 'seed':
      return { kind: 'seed' };
    case 'selection':
      return { kind: 'selection' };
    case 'text':
      return typeof s['default'] === 'string' ? { kind: 'text', default: s['default'] } : null;
    default:
      return null;
  }
}

function parsePorts(v: unknown): NodeDescriptor['inputs'] | null {
  if (!Array.isArray(v)) return null;
  const out: NodeDescriptor['inputs'] = [];
  for (const p of v as unknown[]) {
    const r = rec(p);
    if (r === null || typeof r['key'] !== 'string' || typeof r['label'] !== 'string') return null;
    if (parsePortTypeSpec(r['type']) === null) return null;
    out.push({ key: r['key'], label: r['label'], type: r['type'], required: r['required'] === true });
  }
  return out;
}

/** A param's slider curve (`ui.curve`); linear when absent or unknown. */
function parseCurve(v: unknown): ParamDescriptor['ui']['curve'] {
  return v === 'log' || v === 'exp' ? v : 'linear';
}

/** The backends a node type runs on; CPU only when absent (every node type has a CPU path). */
function parseBackends(v: unknown): NodeDescriptor['backends'] {
  if (!Array.isArray(v)) return ['cpu'];
  const out = (v as unknown[]).filter((b): b is 'cpu' | 'gpu' => b === 'cpu' || b === 'gpu');
  return out.length === 0 ? ['cpu'] : [...new Set(out)];
}

/** Narrows one descriptor JSON value (shape of `nodes.ts` `NodeDescriptor`). */
export function parseDescriptor(json: unknown): NodeDescriptor | null {
  const r = rec(json);
  if (r === null) return null;
  const { ty, label, doc, category } = r;
  if (typeof ty !== 'string' || ty === '' || typeof label !== 'string' || !isCategory(category)) return null;
  const inputs = parsePorts(r['inputs']);
  const outputs = parsePorts(r['outputs']);
  if (inputs === null || outputs === null || !Array.isArray(r['params'])) return null;
  const params: NodeDescriptor['params'] = [];
  const keys = new Set<string>();
  for (const p of r['params'] as unknown[]) {
    const pr = rec(p);
    if (pr === null || typeof pr['key'] !== 'string' || typeof pr['label'] !== 'string') return null;
    if (keys.has(pr['key'])) return null;
    keys.add(pr['key']);
    const spec = parseSpec(pr['spec']);
    if (spec === null) return null;
    params.push({
      key: pr['key'],
      label: pr['label'],
      modulatable: pr['modulatable'] === true,
      doc: typeof pr['doc'] === 'string' ? pr['doc'] : '',
      spec,
      ui: { curve: parseCurve(rec(pr['ui'])?.['curve']) },
    });
  }
  return {
    ty,
    category,
    label,
    doc: typeof doc === 'string' ? doc : '',
    deterministic: r['deterministic'] !== false,
    backends: parseBackends(r['backends']),
    inputs,
    outputs,
    params,
  };
}

/** 07 §8.2 `NodeSearchQuery`. */
export interface NodeSearchQuery {
  readonly text: string;
  /** Wire being dragged: only nodes with a port that accepts it are ranked (by drop class). */
  readonly fromPort?: { readonly type: PortTypeSpec; readonly direction: 'out' | 'in' };
  readonly context: GraphKind;
  /** Restrict to one palette category (the palette's category tabs). */
  readonly category?: NodeCategory | null;
}

/** 07 §8.2 `NodeSearchHit` (graph presets and library subgraphs are hits too). */
export interface NodeSearchHit {
  readonly hit:
    | { readonly kind: 'node'; readonly ty: string }
    | { readonly kind: 'library'; readonly graph: string; readonly name: string }
    | { readonly kind: 'node_preset'; readonly ty: string; readonly preset: string };
  readonly score: number;
  /** Compatibility with `fromPort` (absent without a wire). */
  readonly drop?: DropClass;
  /** Which port of the new node gets wired. */
  readonly portKey?: string;
  /** Matched character ranges of the label, for highlighting. */
  readonly highlights: readonly (readonly [number, number])[];
}

/** Recently / frequently created types (prefs-backed), decayed by age. */
export interface Frecency {
  /** 0 for never used; grows with use and decays with age (unbounded above, typically ≤ 1). */
  readonly score: (ty: string) => number;
}

export const NO_FRECENCY: Frecency = { score: () => 0 };

/** A node preset offered as a palette hit (prefs library, 07 §8.9). */
export interface PresetHitSource {
  readonly id: string;
  readonly name: string;
  readonly ty: string;
}

/** Compatibility weight of a drop class (07 §8.2). */
export function dropWeight(d: DropClass): number {
  switch (d.kind) {
    case 'exact':
      return 1;
    case 'promote':
      return 0.95;
    case 'auto':
      return 0.8;
    case 'explicit':
      return 0.5;
    case 'none':
      return 0;
  }
}

/** First sentence of a doc string (palette rows, search). */
export function firstSentence(doc: string): string {
  const m = /^(.+?[.!?])(\s|$)/s.exec(doc.trim());
  return (m?.[1] ?? doc.trim()).replace(/\s+/g, ' ');
}

/** Lower-case word starts of a label ("Plane wave" → [0, 6]). */
function wordStarts(s: string): number[] {
  const out: number[] = [];
  for (let i = 0; i < s.length; i++) {
    const c = s.charAt(i);
    const prev = i === 0 ? ' ' : s.charAt(i - 1);
    if (/[\p{L}\p{N}]/u.test(c) && !/[\p{L}\p{N}]/u.test(prev)) out.push(i);
  }
  return out;
}

function trigrams(s: string): Set<string> {
  const t = `  ${s} `;
  const out = new Set<string>();
  for (let i = 0; i + 3 <= t.length; i++) out.add(t.slice(i, i + 3));
  return out;
}

/**
 * Text score of one token against a field (0 = no match), with the matched
 * label range: exact 1.0, prefix 0.9, word prefix 0.75, substring 0.5,
 * trigram similarity ≥ 0.45 scaled into 0.15–0.35 (typo tolerance).
 */
function tokenScore(token: string, field: string): { readonly score: number; readonly at: number } {
  const f = field.toLowerCase();
  if (f === token) return { score: 1, at: 0 };
  if (f.startsWith(token)) return { score: 0.9, at: 0 };
  const starts = wordStarts(f);
  for (const s of starts) if (f.startsWith(token, s)) return { score: 0.75, at: s };
  const sub = f.indexOf(token);
  if (sub >= 0) return { score: 0.5, at: sub };
  if (token.length >= 3) {
    const a = trigrams(token);
    const b = trigrams(f);
    let shared = 0;
    for (const g of a) if (b.has(g)) shared++;
    const sim = shared / a.size;
    if (sim >= 0.45) return { score: 0.15 + 0.2 * sim, at: -1 };
  }
  return { score: 0, at: -1 };
}

/** Field weights of the text score (07 §8.2: label, keywords/type ref, category, doc first sentence). */
const FIELD_WEIGHT = { label: 1, ty: 0.7, category: 0.5, doc: 0.35 } as const;

interface TextMatch {
  readonly score: number;
  readonly highlights: readonly (readonly [number, number])[];
}

function textMatch(
  tokens: readonly string[],
  fields: {
    readonly label: string;
    readonly ty: string;
    readonly category: string;
    readonly doc: string;
  },
): TextMatch | null {
  if (tokens.length === 0) return { score: 1, highlights: [] };
  let total = 0;
  const highlights: [number, number][] = [];
  for (const token of tokens) {
    const l = tokenScore(token, fields.label);
    const best = Math.max(
      l.score * FIELD_WEIGHT.label,
      tokenScore(token, fields.ty).score * FIELD_WEIGHT.ty,
      tokenScore(token, fields.category).score * FIELD_WEIGHT.category,
      tokenScore(token, fields.doc).score * FIELD_WEIGHT.doc,
    );
    if (best === 0) return null;
    total += best;
    if (l.at >= 0) highlights.push([l.at, l.at + token.length]);
  }
  highlights.sort((a, b) => a[0] - b[0]);
  const merged: [number, number][] = [];
  for (const h of highlights) {
    const last = merged.at(-1);
    if (last !== undefined && h[0] <= last[1]) last[1] = Math.max(last[1], h[1]);
    else merged.push([h[0], h[1]]);
  }
  return { score: total / tokens.length, highlights: merged };
}

/**
 * The best port of `d` for a wire from `fromPort`: dragging from an output
 * wires one of the new node's inputs; from an input, one of its outputs.
 */
export function bestPort(
  d: NodeDescriptor,
  fromPort: NonNullable<NodeSearchQuery['fromPort']>,
): { readonly portKey: string; readonly drop: DropClass } | null {
  const ports = fromPort.direction === 'out' ? d.inputs : d.outputs;
  let best: { portKey: string; drop: DropClass; w: number } | null = null;
  for (const p of ports) {
    const spec = parsePortTypeSpec(p.type);
    if (spec === null) continue;
    const drop = fromPort.direction === 'out' ? classifyDrop(fromPort.type, spec) : classifyDrop(spec, fromPort.type);
    const w = dropWeight(drop);
    // Required inputs first among equal classes (the wire then clears an E-code).
    const tie = best !== null && w === best.w && p.required && fromPort.direction === 'out';
    if (w > 0 && (best === null || w > best.w || tie)) best = { portKey: p.key, drop, w };
  }
  return best === null ? null : { portKey: best.portKey, drop: best.drop };
}

/** Context weight: a graph kind's own category floats up (Control graphs → Control nodes). */
function contextWeight(d: NodeDescriptor, context: GraphKind): number {
  if (context === 'Control') return d.category === 'Control' ? 1.15 : 0.9;
  return 1;
}

/** Ranks the catalogue for a query (07 §8.2 formula). Pure and synchronous: < 2 ms for 500 types. */
export function searchNodes(
  catalogue: NodeCatalogue,
  query: NodeSearchQuery,
  extras: {
    readonly frecency: Frecency;
    readonly libraries: readonly { readonly id: string; readonly name: string }[];
    readonly presets?: readonly PresetHitSource[];
  },
): readonly NodeSearchHit[] {
  const tokens = query.text
    .toLowerCase()
    .split(/\s+/)
    .filter((t) => t !== '');
  const hits: NodeSearchHit[] = [];
  const nodeHit = (d: NodeDescriptor): { compat: number; drop?: DropClass; portKey?: string } | null => {
    if (query.fromPort === undefined) return { compat: 1 };
    const p = bestPort(d, query.fromPort);
    return p === null ? null : { compat: dropWeight(p.drop), drop: p.drop, portKey: p.portKey };
  };

  for (const d of catalogue.all) {
    if (PALETTE_HIDDEN.has(d.ty)) continue;
    if (query.category !== undefined && query.category !== null && d.category !== query.category) continue;
    const c = nodeHit(d);
    if (c === null) continue;
    const t = textMatch(tokens, { label: d.label, ty: d.ty, category: d.category, doc: firstSentence(d.doc) });
    if (t === null) continue;
    const frec = 1 + 0.5 * Math.max(0, extras.frecency.score(d.ty));
    hits.push({
      hit: { kind: 'node', ty: d.ty },
      score: t.score * c.compat * frec * contextWeight(d, query.context),
      ...(c.drop === undefined ? {} : { drop: c.drop }),
      ...(c.portKey === undefined ? {} : { portKey: c.portKey }),
      highlights: t.highlights,
    });
  }

  for (const p of extras.presets ?? []) {
    const d = catalogue.get(p.ty);
    if (d === undefined || PALETTE_HIDDEN.has(d.ty)) continue;
    if (query.category !== undefined && query.category !== null && d.category !== query.category) continue;
    const c = nodeHit(d);
    if (c === null) continue;
    const t = textMatch(tokens, { label: p.name, ty: d.label, category: d.category, doc: '' });
    if (t === null) continue;
    // Presets rank just under their node type for the same text (and above it once named).
    hits.push({
      hit: { kind: 'node_preset', ty: p.ty, preset: p.id },
      score: t.score * c.compat * 0.92 * (1 + 0.5 * Math.max(0, extras.frecency.score(`${p.ty}#${p.id}`))),
      ...(c.drop === undefined ? {} : { drop: c.drop }),
      ...(c.portKey === undefined ? {} : { portKey: c.portKey }),
      highlights: t.highlights,
    });
  }

  if (
    query.fromPort === undefined &&
    (query.category === undefined || query.category === null || query.category === 'Structure')
  ) {
    for (const lib of extras.libraries) {
      const t = textMatch(tokens, { label: lib.name, ty: 'library subgraph', category: 'Structure', doc: '' });
      if (t === null) continue;
      hits.push({
        hit: { kind: 'library', graph: lib.id, name: lib.name },
        score: t.score * 0.9 * (1 + 0.5 * Math.max(0, extras.frecency.score(`library:${lib.id}`))),
        highlights: t.highlights,
      });
    }
  }

  const labelOf = (h: NodeSearchHit): string =>
    h.hit.kind === 'library' ? h.hit.name : (catalogue.get(h.hit.ty)?.label ?? h.hit.ty);
  const catIndex = (h: NodeSearchHit): number => {
    if (h.hit.kind === 'library') return CATEGORY_ORDER.indexOf('Structure');
    const d = catalogue.get(h.hit.ty);
    return d === undefined ? CATEGORY_ORDER.length : CATEGORY_ORDER.indexOf(d.category);
  };
  return hits.sort(
    (a, b) =>
      b.score - a.score ||
      (tokens.length === 0 ? catIndex(a) - catIndex(b) : 0) ||
      labelOf(a).localeCompare(labelOf(b), 'en'),
  );
}

/** Short name of a port type spec for signatures (`Field·Color`, `Frame`, `T0`, `Lifted·T1`). */
export function specShortName(json: unknown): string {
  const s = parsePortTypeSpec(json);
  if (s === null) return '?';
  switch (s.kind) {
    case 'exact':
      return s.type.replace(/^(Field|PixelSignal)<(\w+)>$/, '$1·$2');
    case 'var':
      return s.class === 'Any' ? 'Any' : s.class;
    case 'lifted':
      return `Lifted·${s.elemClass}`;
  }
}

/** `Field·Color → Frame` style port signature of a descriptor (palette rows). */
export function portSignature(d: NodeDescriptor): string {
  const side = (ports: NodeDescriptor['inputs']): string => {
    if (ports.length === 0) return '∅';
    const names = ports.map((p) => specShortName(p.type));
    const unique = [...new Set(names)];
    return unique.length === 1 && names.length > 1 ? `${String(names.length)}×${unique[0] ?? ''}` : names.join(', ');
  };
  return `${side(d.inputs)} → ${side(d.outputs)}`;
}
