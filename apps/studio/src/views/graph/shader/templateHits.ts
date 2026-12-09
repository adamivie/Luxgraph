/**
 * "New shader node" in the node palette (07 §8.2; docs/dev/M1c-B3.md §3.8):
 * the Field / Pixel / Image templates are palette hits next to the built-in
 * nodes (queries such as "shader", "wgsl", "field shader", "new"). Each
 * template is reflected once per connection (`shader.reflect`, memoized), so
 * its hit has a real descriptor: port signature, ghost preview and drop-class
 * wiring work exactly as for built-in nodes. The descriptors join the
 * palette's catalogue under a template type ref (`shader.template:<flavour>`)
 * that is never sent: Enter creates the node with `add_shader_node` (client
 * ULID) plus `connect` when opened from a wire, in one envelope, selects it
 * and focuses its code editor.
 */

import { useEffect, useSyncExternalStore } from 'react';

import {
  firstSentence,
  type GraphKind,
  type GraphTarget,
  type NodeCatalogue,
  type NodeDescriptor,
  parseDescriptor,
  parseReflectResult,
  type ShaderFlavour,
  shaderTemplates,
  type ShaderTemplate,
  withUserTypes,
} from '@/model';
import { type ShellServices, useServices } from '@/shell';

import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { reflectRequest } from './useShaderReflect';

/** Type ref prefix of a template hit (palette only; never reaches the engine). */
export const TEMPLATE_TYPE_PREFIX = 'shader.template:';

export interface ShaderTemplateHit {
  readonly template: ShaderTemplate;
  /** The reflected descriptor; null until the reflect answered (row shown without signature). */
  readonly descriptor: NodeDescriptor | null;
  readonly score: number;
}

/** A reflected template: the rewritten descriptor JSON (template type ref) and its parse. */
interface Reflected {
  readonly json: unknown;
  readonly descriptor: NodeDescriptor;
}

const FLAVOUR_WORD: Readonly<Record<ShaderFlavour, string>> = { field: 'Field', pixel: 'Pixel', image: 'Image' };

/** The template type ref of a flavour. */
export function templateType(flavour: ShaderFlavour): string {
  return `${TEMPLATE_TYPE_PREFIX}${flavour}`;
}

/** The flavour of a template type ref, or null for any other type. */
export function templateFlavour(ty: string): ShaderFlavour | null {
  if (!ty.startsWith(TEMPLATE_TYPE_PREFIX)) return null;
  const f = ty.slice(TEMPLATE_TYPE_PREFIX.length);
  return f === 'field' || f === 'pixel' || f === 'image' ? f : null;
}

/** A reflected descriptor JSON rewritten as the palette entry of its template. */
export function templateDescriptorJson(template: ShaderTemplate, descriptor: unknown): unknown {
  if (typeof descriptor !== 'object' || descriptor === null || Array.isArray(descriptor)) return null;
  return {
    ...(descriptor as Readonly<Record<string, unknown>>),
    ty: templateType(template.flavour),
    label: template.label,
    doc: `New WGSL shader node (${FLAVOUR_WORD[template.flavour]} flavour). ${template.description}`,
  };
}

// ------------------------------------------------------------------ per-window cache

interface Cache {
  /** The connection the values were reflected on. */
  connection: unknown;
  values: ReadonlyMap<ShaderFlavour, Reflected>;
  inFlight: boolean;
  readonly listeners: Set<() => void>;
}

const caches = new WeakMap<ShellServices, Cache>();

function cacheOf(services: ShellServices): Cache {
  let c = caches.get(services);
  if (c === undefined) {
    c = { connection: null, values: new Map(), inFlight: false, listeners: new Set() };
    caches.set(services, c);
  }
  return c;
}

/** Reflects the templates for the current connection unless done (or under way). */
function ensureReflected(services: ShellServices): void {
  const cache = cacheOf(services);
  const connection = services.host.connection;
  if (connection === null || services.store.getState().conn.state.kind !== 'live') return;
  if (cache.inFlight || (cache.connection === connection && cache.values.size === shaderTemplates().length)) return;
  cache.inFlight = true;
  void Promise.all(
    shaderTemplates().map(async (t): Promise<readonly [ShaderFlavour, Reflected] | null> => {
      const res = parseReflectResult(await reflectRequest(services, t.source).catch(() => null));
      const json = templateDescriptorJson(t, res?.descriptor ?? null);
      const descriptor = json === null ? null : parseDescriptor(json);
      return descriptor === null ? null : [t.flavour, { json, descriptor }];
    }),
  ).then((entries) => {
    cache.inFlight = false;
    cache.connection = connection;
    cache.values = new Map(entries.filter((e): e is readonly [ShaderFlavour, Reflected] => e !== null));
    for (const l of [...cache.listeners]) l();
  });
}

const EMPTY: ReadonlyMap<ShaderFlavour, Reflected> = new Map();

function useReflectedTemplates(): ReadonlyMap<ShaderFlavour, Reflected> {
  const services = useServices();
  const cache = cacheOf(services);
  const values = useSyncExternalStore(
    (fn) => {
      cache.listeners.add(fn);
      return () => {
        cache.listeners.delete(fn);
      };
    },
    () => (cache.connection === services.host.connection ? cache.values : EMPTY),
  );
  useEffect(() => {
    ensureReflected(services);
    const unsubHost = services.host.subscribe(() => {
      ensureReflected(services);
    });
    const unsubStore = services.store.subscribe((s, prev) => {
      if (s.conn.state.kind === 'live' && prev.conn.state.kind !== 'live') ensureReflected(services);
    });
    return () => {
      unsubHost();
      unsubStore();
    };
  }, [services]);
  return values;
}

/** Reflected descriptors of the templates (empty until answered; refreshed on reconnect). */
export function useShaderTemplateDescriptors(): ReadonlyMap<ShaderFlavour, NodeDescriptor> {
  const reflected = useReflectedTemplates();
  return new Map([...reflected].map(([f, r]) => [f, r.descriptor]));
}

/**
 * Templates are offered where a shader node can be created: any graph that is
 * not a Control graph, inside an inline subgraph too when the engine addresses
 * graph commands with `at` (`graph.at.v1`, M1c-C1 X1 / §6.6: the shader node
 * is then created, edited and reported there like at the top level).
 */
export function templatesOffered(target: GraphTarget | null, context: GraphKind, nativeAt: boolean): boolean {
  return target !== null && context !== 'Control' && (target.chain.length === 0 || nativeAt);
}

/**
 * The palette catalogue plus the reflected templates (when offered), so the
 * template hits rank, filter by category, wire and ghost like built-ins.
 */
export function useCatalogueWithTemplates(
  catalogue: NodeCatalogue,
  target: GraphTarget | null,
  context: GraphKind,
): NodeCatalogue {
  const reflected = useReflectedTemplates();
  const nativeAt = useGraphFeature(GRAPH_FEATURES.at);
  if (!templatesOffered(target, context, nativeAt) || reflected.size === 0) return catalogue;
  return withTemplates(catalogue, reflected);
}

const augmented = new WeakMap<
  NodeCatalogue,
  { readonly from: ReadonlyMap<ShaderFlavour, Reflected>; readonly cat: NodeCatalogue }
>();

function withTemplates(catalogue: NodeCatalogue, reflected: ReadonlyMap<ShaderFlavour, Reflected>): NodeCatalogue {
  const hit = augmented.get(catalogue);
  if (hit?.from === reflected) return hit.cat;
  const cat = withUserTypes(
    catalogue,
    [...reflected.values()].map((r) => r.json),
  ).catalogue;
  augmented.set(catalogue, { from: reflected, cat });
  return cat;
}

/**
 * Template hits for a palette query, best first (empty query: all three, in
 * flavour order). Every token must occur in the template's words (label,
 * flavour, "shader", "wgsl", "new", the description); a token at the start of
 * the label scores highest.
 */
export function searchShaderTemplates(
  query: string,
  descriptors: ReadonlyMap<ShaderFlavour, NodeDescriptor>,
): readonly ShaderTemplateHit[] {
  const tokens = query
    .toLowerCase()
    .split(/\s+/)
    .filter((t) => t !== '');
  const out: ShaderTemplateHit[] = [];
  for (const template of shaderTemplates()) {
    const label = template.label.toLowerCase();
    const words = `${label} ${template.flavour} shader wgsl new ${firstSentence(template.description).toLowerCase()}`;
    let score = 1;
    let matched = true;
    for (const t of tokens) {
      if (label.startsWith(t)) score += 3;
      else if (new RegExp(`\\b${t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`).test(words)) score += 2;
      else if (words.includes(t)) score += 1;
      else matched = false;
    }
    if (matched) out.push({ template, descriptor: descriptors.get(template.flavour) ?? null, score });
  }
  return out.sort((a, b) => b.score - a.score);
}
