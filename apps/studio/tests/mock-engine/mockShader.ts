/**
 * Mock WGSL shader support (docs/dev/M1c-B3.md §3.12): a deterministic
 * reflector good enough for the editor's e2e and component tests, plus the
 * scripted build states of `shader.status`.
 *
 * - Reflection: flavour from the entry point (`fn field|pixel|image(`),
 *   `//! lux.*` directives into descriptor params and ports, `struct Params`
 *   members; `E0701` with UTF-16 spans for unbalanced braces, a missing entry
 *   point, a legacy `//! @param`, a directive naming no `Params` member and
 *   an undeclared identifier from {@link UNDECLARED}; `W0703` for unknown
 *   directive kinds. `ty` = `user.shader:` + sha256 of the source (UTF-8).
 * - Status: every top-level `user.shader:` node of a graph is `ok`, or
 *   `invalid` when its stored source does not reflect, unless a state was
 *   scripted with {@link MockShaders.setState} (`mock.setShaderState`).
 *   `shader.enable {ty}` clears `suspect` for the nodes of that type.
 *
 * Owner: editor agent.
 */

import { type Json } from '../../src/model/json';
import { paramsMembers, scanDirectives, stripComments } from '../../src/model/shader/directives';

type Rec = Record<string, unknown>;

const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);

export const SHADER_PREFIX = 'user.shader:';

/** Identifiers the mock reports as undeclared (naga's "no definition in scope"). */
export const UNDECLARED: readonly string[] = ['undefined_value', 'not_declared', 'missing_fn'];

// ------------------------------------------------------------------ sha256 (sync, pure)

const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
  0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
  0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
  0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
  0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
  0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
  0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
  0xc67178f2,
]);

/** SHA-256 of the UTF-8 bytes of `text`, lowercase hex (what the engine hashes into the type ref). */
export function sha256Hex(text: string): string {
  const bytes = new TextEncoder().encode(text);
  const bitLen = bytes.length * 8;
  const padded = new Uint8Array((((bytes.length + 9 + 63) >> 6) << 6) >>> 0);
  padded.set(bytes);
  padded[bytes.length] = 0x80;
  const view = new DataView(padded.buffer);
  view.setUint32(padded.length - 8, Math.floor(bitLen / 0x100000000));
  view.setUint32(padded.length - 4, bitLen >>> 0);
  const h = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  const w = new Uint32Array(64);
  const rotr = (x: number, n: number): number => (x >>> n) | (x << (32 - n));
  for (let off = 0; off < padded.length; off += 64) {
    for (let i = 0; i < 16; i++) w[i] = view.getUint32(off + i * 4);
    for (let i = 16; i < 64; i++) {
      const a = w[i - 15] ?? 0;
      const b = w[i - 2] ?? 0;
      const s0 = rotr(a, 7) ^ rotr(a, 18) ^ (a >>> 3);
      const s1 = rotr(b, 17) ^ rotr(b, 19) ^ (b >>> 10);
      w[i] = ((w[i - 16] ?? 0) + s0 + (w[i - 7] ?? 0) + s1) >>> 0;
    }
    let [a, b, c, d, e, f, g, hh] = [
      h[0] ?? 0,
      h[1] ?? 0,
      h[2] ?? 0,
      h[3] ?? 0,
      h[4] ?? 0,
      h[5] ?? 0,
      h[6] ?? 0,
      h[7] ?? 0,
    ];
    for (let i = 0; i < 64; i++) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = (e & f) ^ (~e & g);
      const t1 = (hh + S1 + ch + (K[i] ?? 0) + (w[i] ?? 0)) >>> 0;
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) >>> 0;
      hh = g;
      g = f;
      f = e;
      e = (d + t1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (t1 + t2) >>> 0;
    }
    const add = [a, b, c, d, e, f, g, hh];
    for (let i = 0; i < 8; i++) h[i] = ((h[i] ?? 0) + (add[i] ?? 0)) >>> 0;
  }
  return [...h].map((x) => x.toString(16).padStart(8, '0')).join('');
}

/** The type ref of a source. */
export function shaderType(source: string): string {
  return `${SHADER_PREFIX}${sha256Hex(source)}`;
}

// ------------------------------------------------------------------ reflection

interface Diag {
  readonly severity: 'Error' | 'Warning' | 'Info';
  readonly code: string;
  readonly message: string;
  readonly span?: { readonly line: number; readonly col: number; readonly len: number };
}

type Flavour = 'field' | 'pixel' | 'image';

const OUTPUT_TYPE: Readonly<Record<Flavour, Json>> = {
  field: { Exact: { Field: 'Color' } },
  pixel: { Exact: 'Frame' },
  image: { Exact: 'Texture' },
};

const CATEGORY: Readonly<Record<Flavour, string>> = { field: 'Field', pixel: 'Filter', image: 'Generator' };

/** 1-based line and UTF-16 column of `offset`. */
function position(source: string, offset: number): { line: number; col: number } {
  let line = 1;
  let start = 0;
  for (let i = source.indexOf('\n'); i >= 0 && i < offset; i = source.indexOf('\n', i + 1)) {
    line += 1;
    start = i + 1;
  }
  return { line, col: offset - start + 1 };
}

function spanAt(source: string, offset: number, len: number): NonNullable<Diag['span']> {
  return { ...position(source, offset), len };
}

function num(text: string | undefined, fallback: number): number {
  const v = text === undefined ? Number.NaN : Number(text);
  return Number.isFinite(v) ? v : fallback;
}

function tuple(text: string | undefined): number[] | null {
  if (text === undefined) return null;
  const m = /^\(([^)]*)\)$/.exec(text.trim());
  if (m === null) return null;
  return (m[1] ?? '').split(',').map((s) => num(s.trim(), 0));
}

function hexColor(text: string | undefined): number[] | null {
  const m = /^#([0-9a-fA-F]{6})([0-9a-fA-F]{2})?$/.exec(text?.trim() ?? '');
  if (m === null) return null;
  const hex = m[1] ?? '000000';
  const lin = (k: number): number => {
    const c = parseInt(hex.slice(2 * k, 2 * k + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  };
  return [lin(0), lin(1), lin(2), m[2] === undefined ? 1 : parseInt(m[2], 16) / 255];
}

function quoted(body: string, attr: string): string | null {
  const m = new RegExp(`\\b${attr}\\s*(?:=\\s*|\\(\\s*)"([^"]*)"`).exec(body);
  return m?.[1] ?? null;
}

/** One `lux.param` as a descriptor param. */
function paramOf(name: string, body: string): Json {
  const m = /:\s*(\w+)(?:\(([^)]*)\))?\s*(?:=\s*(\([^)]*\)|#[0-9a-fA-F]+|[^\s]+))?/.exec(body);
  const type = m?.[1] ?? 'f32';
  const def = m?.[3];
  const range = /\brange\(\s*([^,]+?)\s*,\s*([^)]+?)\s*\)/.exec(body);
  const unit = /\bunit\(\s*([^)]+?)\s*\)/.exec(body)?.[1] ?? '';
  const curve = /\bcurve\(\s*(linear|log|exp)\s*\)/.exec(body)?.[1] ?? 'linear';
  const label = quoted(body, 'label') ?? name;
  const doc = quoted(body, 'doc') ?? '';
  let spec: Json;
  switch (type) {
    case 'i32':
    case 'u32':
      spec = {
        kind: 'int',
        min: num(range?.[1], type === 'u32' ? 0 : -2147483648),
        max: num(range?.[2], type === 'u32' ? 4294967295 : 2147483647),
        default: num(def, 0),
      };
      break;
    case 'bool':
      spec = { kind: 'bool', default: def === 'true' };
      break;
    case 'color':
      spec = { kind: 'color', default: hexColor(def) ?? tuple(def) ?? [0, 0, 0, 1], alpha: 1 };
      break;
    case 'vec2':
    case 'vec3':
    case 'vec4': {
      const n = Number(type.slice(3));
      spec = { kind: 'vec', n, default: tuple(def)?.slice(0, n) ?? new Array<number>(n).fill(0), unit };
      break;
    }
    case 'enum': {
      const options = (m?.[2] ?? '')
        .split(',')
        .map((s) => s.trim())
        .filter((s) => s !== '');
      spec = {
        kind: 'enum',
        options: options.map((key) => ({ key, label: key })),
        default: Math.max(0, options.indexOf(def ?? '')),
      };
      break;
    }
    default:
      spec = { kind: 'float', min: num(range?.[1], 0), max: num(range?.[2], 1), default: num(def, 0), unit };
  }
  return { key: name, label, modulatable: true, doc, spec, ui: { curve } };
}

const textParam = (key: string, label: string, doc: string): Json => ({
  key,
  label,
  modulatable: false,
  doc,
  spec: { kind: 'text', default: '' },
  ui: { curve: 'linear' },
});

/** `shader.reflect {source}` (`ShaderReflectResult`). */
export function reflectShader(source: string): Json {
  const diagnostics: Diag[] = [];
  const code = stripComments(source);
  const directives = scanDirectives(source);
  const lines = source.split('\n');
  const lineStart = (line: number): number => {
    let at = 0;
    for (let i = 1; i < line; i++) at += (lines[i - 1]?.length ?? 0) + 1;
    return at;
  };

  // Entry point (flavour).
  const entry = /\bfn\s+(field|pixel|image)\s*\(/.exec(code);
  const flavour = (entry?.[1] ?? null) as Flavour | null;
  if (flavour === null)
    diagnostics.push({
      severity: 'Error',
      code: 'E0701',
      message:
        'no shader entry point: define `fn field(ctx: LuxCtx)`, `fn pixel(ctx: LuxCtx)` or `fn image(ctx: LuxCtx)`',
      span: { line: 1, col: 1, len: 0 },
    });

  // Braces.
  const open: number[] = [];
  for (let i = 0; i < code.length; i++) {
    const c = code.charAt(i);
    if (c === '{') open.push(i);
    else if (c === '}') {
      if (open.length === 0) {
        diagnostics.push({ severity: 'Error', code: 'E0701', message: 'unexpected `}`', span: spanAt(source, i, 1) });
      } else open.pop();
    }
  }
  const unclosed = open.at(-1);
  if (unclosed !== undefined)
    diagnostics.push({
      severity: 'Error',
      code: 'E0701',
      message: 'unclosed `{`: expected `}` before the end of the source',
      span: spanAt(source, unclosed, 1),
    });

  // Undeclared identifiers.
  for (const name of UNDECLARED) {
    const re = new RegExp(`\\b${name}\\b`, 'g');
    for (let m = re.exec(code); m !== null; m = re.exec(code))
      diagnostics.push({
        severity: 'Error',
        code: 'E0701',
        message: `no definition in scope for identifier: \`${name}\``,
        span: spanAt(source, m.index, name.length),
      });
  }

  // Directives.
  const members = new Set(paramsMembers(source).map((m) => m.name));
  const params: Json[] = [];
  const inputs: Json[] = [];
  let nodeName: string | null = null;
  let category: string | null = null;
  let nodeDoc = '';
  let size: readonly [number, number] = [512, 512];
  for (const d of directives) {
    const text = lines[d.line - 1] ?? '';
    const start = lineStart(d.line);
    const head = d.tokens[1];
    if (head === undefined) continue;
    const headText = source.slice(head.range.from, head.range.to);
    const headSpan = spanAt(source, head.range.from, head.range.to - head.range.from);
    if (headText.startsWith('@')) {
      diagnostics.push({
        severity: 'Error',
        code: 'E0701',
        message: `legacy directive '${headText}' — use '//! lux.param NAME : TYPE = DEFAULT range(a,b)' (see docs/spec/02-node-graph.md §10.3)`,
        span: headSpan,
      });
      continue;
    }
    if (d.kind === null) {
      if (headText.startsWith('lux.'))
        diagnostics.push({
          severity: 'Warning',
          code: 'W0703',
          message: `unknown directive '${headText}' (ignored)`,
          span: headSpan,
        });
      continue;
    }
    const body = text.slice(head.range.to - start);
    switch (d.kind) {
      case 'node':
        nodeName = quoted(body, 'name') ?? nodeName;
        category = quoted(body, 'category') ?? category;
        nodeDoc = quoted(body, 'doc') ?? nodeDoc;
        break;
      case 'param': {
        if (d.name === null) break;
        const nameTok = d.tokens.find((t) => t.role === 'name');
        if (members.size > 0 && !members.has(d.name)) {
          diagnostics.push({
            severity: 'Error',
            code: 'E0701',
            message: `lux.param '${d.name}' names no member of struct Params`,
            span:
              nameTok === undefined
                ? headSpan
                : spanAt(source, nameTok.range.from, nameTok.range.to - nameTok.range.from),
          });
          break;
        }
        params.push(paramOf(d.name, body));
        break;
      }
      case 'input':
        if (d.name !== null)
          inputs.push({
            key: d.name,
            label: d.name,
            required: false,
            type: /:\s*frame\b/.test(body) ? { Exact: 'Frame' } : { Exact: 'Texture' },
          });
        break;
      case 'output': {
        const s = /\bsize\(\s*(\d+)\s*,\s*(\d+)\s*\)/.exec(body);
        if (s !== null) size = [num(s[1], 512), num(s[2], 512)];
        break;
      }
    }
  }
  // Members without a directive get defaults.
  for (const m of paramsMembers(source)) {
    if (params.some((p) => isRec(p) && p['key'] === m.name)) continue;
    params.push(paramOf(m.name, `: ${m.type === 'u32' ? 'u32' : m.type === 'i32' ? 'i32' : 'f32'}`));
  }

  const errors = diagnostics.some((d) => d.severity === 'Error');
  if (errors || flavour === null) return { diagnostics: diagnostics as unknown as Json };
  const ty = shaderType(source);
  const allParams: Json[] = [
    textParam('source', 'Source', 'The WGSL source with //! lux.* directives.'),
    textParam('file', 'File', 'Hot-reloaded .wgsl file (optional).'),
    ...params,
  ];
  if (flavour === 'image')
    allParams.push(
      {
        key: 'width',
        label: 'Width',
        modulatable: false,
        doc: 'Texture width in texels.',
        spec: { kind: 'int', min: 1, max: 16384, default: size[0] },
        ui: { curve: 'linear' },
      },
      {
        key: 'height',
        label: 'Height',
        modulatable: false,
        doc: 'Texture height in texels.',
        spec: { kind: 'int', min: 1, max: 16384, default: size[1] },
        ui: { curve: 'linear' },
      },
    );
  const descriptor: Json = {
    ty,
    category: category ?? CATEGORY[flavour],
    label: nodeName ?? 'Shader',
    doc: nodeDoc,
    deterministic: true,
    backends: ['gpu'],
    inputs,
    outputs: [{ key: 'out', label: 'Out', required: false, type: OUTPUT_TYPE[flavour] }],
    params: allParams,
  };
  return { ty, descriptor, diagnostics: diagnostics as unknown as Json };
}

/** The reflect result's error diagnostics (empty when it reflects). */
export function reflectErrors(source: string): Diag[] {
  const r = reflectShader(source);
  const list = isRec(r) && Array.isArray(r['diagnostics']) ? (r['diagnostics'] as unknown as Diag[]) : [];
  return list.filter((d) => d.severity === 'Error');
}

/** The descriptor of a source, or null when it does not reflect. */
export function descriptorOf(source: string): Json | null {
  const r = reflectShader(source);
  return isRec(r) && isRec(r['descriptor']) ? r['descriptor'] : null;
}

// ------------------------------------------------------------------ build states

export type MockShaderState = 'ok' | 'invalid' | 'cpu_backend' | 'suspect' | 'rejected_last_good' | 'rejected_black';

interface Scripted {
  readonly state: MockShaderState;
  readonly diagnostics: readonly Json[];
}

function graphOf(doc: Readonly<Record<string, unknown>>, id: unknown): Rec | null {
  const graphs = doc['graphs'];
  if (typeof id !== 'string' || !isRec(graphs)) return null;
  const g = graphs[id];
  return isRec(g) ? g : null;
}

/** The shader nodes of `graph` and of its inline subgraphs, depth first, each with its host chain (as the engine lists them, M1c-C1 §6.6). */
function shaderNodes(graph: Rec, at: readonly string[] = []): [string, Rec, readonly string[]][] {
  const nodes = isRec(graph['nodes']) ? graph['nodes'] : {};
  const out: [string, Rec, readonly string[]][] = [];
  for (const [id, n] of Object.entries(nodes)) {
    if (!isRec(n)) continue;
    if (typeof n['ty'] === 'string' && n['ty'].startsWith(SHADER_PREFIX)) out.push([id, n, at]);
    const sub = isRec(n['subgraph']) ? n['subgraph']['Inline'] : undefined;
    if (isRec(sub)) out.push(...shaderNodes(sub, [...at, id]));
  }
  return out;
}

/** The doc path of `node` at the host chain `at` of graph `graph`. */
function nodePath(graph: string, at: readonly string[], node: string): string {
  return `/graphs/${graph}${at.map((h) => `/nodes/${h}/subgraph/Inline`).join('')}/nodes/${node}`;
}

function sourceOf(node: Rec): string {
  const params = isRec(node['params']) ? node['params'] : {};
  return typeof params['source'] === 'string' ? params['source'] : '';
}

/** Scripted build states of shader nodes (by node id). */
export class MockShaders {
  private readonly scripted = new Map<string, Scripted>();

  /** Scripts the state of `node` (`ok` clears it). Diagnostics default to a GPU rejection message. */
  setState(node: string, state: MockShaderState, diagnostics?: readonly unknown[]): void {
    if (state === 'ok') {
      this.scripted.delete(node);
      return;
    }
    const given = diagnostics?.filter((d): d is Json => isRec(d));
    this.scripted.set(node, { state, diagnostics: given ?? defaultDiagnostics(state) });
  }

  /** `shader.enable {ty}`: clears `suspect` on the nodes of `ty`. */
  enable(doc: Readonly<Record<string, unknown>>, ty: string): Json {
    let was = false;
    const graphs = isRec(doc['graphs']) ? doc['graphs'] : {};
    for (const g of Object.values(graphs)) {
      if (!isRec(g)) continue;
      for (const [id, n] of shaderNodes(g)) {
        if (n['ty'] !== ty || this.scripted.get(id)?.state !== 'suspect') continue;
        this.scripted.delete(id);
        was = true;
      }
    }
    return { was_suspect: was };
  }

  /** `engine.gpu_retry`: the GPU is back (scripted `cpu_backend` states clear). */
  gpuRetry(): void {
    for (const [id, s] of [...this.scripted]) if (s.state === 'cpu_backend') this.scripted.delete(id);
  }

  /** `shader.status {graph}`. */
  status(doc: Readonly<Record<string, unknown>>, params: Rec): Json {
    const graph = graphOf(doc, params['graph']);
    if (graph === null) throw new Error(`unknown graph ${String(params['graph'])}`);
    const nodes = shaderNodes(graph).map(([id, n, at]) => {
      const scripted = this.scripted.get(id);
      const errors = reflectErrors(sourceOf(n));
      const state: MockShaderState = errors.length > 0 ? 'invalid' : (scripted?.state ?? 'ok');
      const diagnostics = state === 'invalid' ? (errors as unknown as Json[]) : [...(scripted?.diagnostics ?? [])];
      return { node: id, ...(at.length > 0 ? { at: [...at] } : {}), ty: n['ty'] as string, state, diagnostics };
    });
    const cpu = nodes.some((n) => n.state === 'cpu_backend');
    return { backend: cpu ? 'cpu' : 'gpu', nodes: nodes as unknown as Json };
  }

  /** Shader diagnostics of a graph for `graph.diagnostics` (`GraphDiagnosticInfo[]`). */
  graphDiagnostics(doc: Readonly<Record<string, unknown>>, graphId: string, epoch: number): Json[] {
    const graph = graphOf(doc, graphId);
    if (graph === null) return [];
    const out: Json[] = [];
    const st = this.status(doc, { graph: graphId });
    const list = isRec(st) && Array.isArray(st['nodes']) ? (st['nodes'] as unknown[]) : [];
    for (const raw of list) {
      if (!isRec(raw) || raw['state'] === 'ok') continue;
      const diags = Array.isArray(raw['diagnostics']) ? (raw['diagnostics'] as unknown[]) : [];
      for (const d of diags) {
        if (!isRec(d)) continue;
        out.push({
          diagnostic: {
            ...(d as Record<string, Json>),
            target: nodePath(graphId, Array.isArray(raw['at']) ? raw['at'].map(String) : [], String(raw['node'])),
            epoch,
          },
          fixes: [],
        });
      }
    }
    return out;
  }
}

function defaultDiagnostics(state: MockShaderState): Json[] {
  switch (state) {
    case 'rejected_last_good':
    case 'rejected_black':
      return [
        {
          severity: 'Error',
          code: 'E0701',
          message: 'GPU pipeline rejected shader: Validation Error: entry point `cs_main` uses too many registers',
          span: { line: 1, col: 1, len: 0 },
        },
      ];
    case 'suspect':
      return [
        {
          severity: 'Warning',
          code: 'W0704',
          message: 'shader suspected of losing the GPU device; disabled until enabled again',
        },
      ];
    case 'cpu_backend':
      return [
        { severity: 'Error', code: 'E0501', message: 'shader nodes need a GPU backend; the engine runs on the CPU' },
      ];
    case 'ok':
    case 'invalid':
      return [];
  }
}
