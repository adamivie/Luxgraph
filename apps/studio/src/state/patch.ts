/**
 * RFC 6902 JSON Patch application with structural sharing (07 §4.4).
 *
 * Patches from the engine (01 §10.5) are applied with immer `produce`, so
 * untouched subtrees keep their identity and selectors re-render only what
 * changed. Implemented here rather than with immer's `applyPatches` because the
 * engine sends full RFC 6902 (`move`, `copy`, `test`, `-` append, RFC 6901
 * escaping) and failures must be detected, not silently ignored: any invalid
 * op throws {@link PatchError}, the whole patch is discarded (immer rolls the
 * draft back) and the caller resynchronizes.
 */

import { type Draft, produce } from 'immer';

import { type PatchOp } from '@/net';

export class PatchError extends Error {
  readonly opIndex: number;
  constructor(opIndex: number, message: string) {
    super(`op ${opIndex}: ${message}`);
    this.name = 'PatchError';
    this.opIndex = opIndex;
  }
}

/** Parses an RFC 6901 pointer into unescaped reference tokens (`~1` → `/`, then `~0` → `~`). */
export function parsePointer(pointer: string): string[] {
  if (pointer === '') return [];
  if (!pointer.startsWith('/')) throw new Error(`invalid JSON pointer ${JSON.stringify(pointer)}`);
  return pointer
    .slice(1)
    .split('/')
    .map((t) => {
      if (/~[^01]|~$/.test(t)) throw new Error(`invalid escape in JSON pointer token ${JSON.stringify(t)}`);
      return t.replace(/~1/g, '/').replace(/~0/g, '~');
    });
}

/** Builds an RFC 6901 pointer from tokens. */
export function toPointer(tokens: readonly (string | number)[]): string {
  return tokens.map((t) => `/${String(t).replace(/~/g, '~0').replace(/\//g, '~1')}`).join('');
}

type Container = Record<string, unknown> | unknown[];

function isContainer(v: unknown): v is Container {
  return typeof v === 'object' && v !== null;
}

function isObj(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** Keys that would reach the prototype chain; never valid in the canonical document. */
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

function arrayIndex(token: string, length: number, allowEnd: boolean, i: number): number {
  if (allowEnd && token === '-') return length;
  if (!/^(0|[1-9]\d*)$/.test(token)) throw new PatchError(i, `invalid array index ${JSON.stringify(token)}`);
  const n = Number(token);
  if (n > length || (!allowEnd && n === length)) throw new PatchError(i, `array index ${n} out of bounds`);
  return n;
}

function checkKey(key: string, i: number): void {
  if (FORBIDDEN_KEYS.has(key)) throw new PatchError(i, `forbidden key ${JSON.stringify(key)}`);
}

function hasOwn(o: object, k: string): boolean {
  return Object.prototype.hasOwnProperty.call(o, k);
}

/** Resolves the parent container of `tokens` (which must be non-empty). */
function parentOf(root: unknown, tokens: readonly string[], i: number): Container {
  let cur: unknown = root;
  for (let k = 0; k < tokens.length - 1; k++) {
    const t = tokens[k] ?? '';
    if (Array.isArray(cur)) cur = cur[arrayIndex(t, cur.length, false, i)];
    else if (isObj(cur) && hasOwn(cur, t)) cur = cur[t];
    else throw new PatchError(i, `path not found at ${toPointer(tokens.slice(0, k + 1))}`);
  }
  if (!isContainer(cur)) throw new PatchError(i, `parent of ${toPointer(tokens)} is not a container`);
  return cur;
}

function getAt(root: unknown, tokens: readonly string[], i: number): unknown {
  if (tokens.length === 0) return root;
  const parent = parentOf(root, tokens, i);
  const last = tokens[tokens.length - 1] ?? '';
  if (Array.isArray(parent)) return parent[arrayIndex(last, parent.length, false, i)];
  if (!hasOwn(parent, last)) throw new PatchError(i, `path not found: ${toPointer(tokens)}`);
  return parent[last];
}

/** Deep JSON equality for `test`. */
export function jsonEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((x, k) => jsonEqual(x, b[k]));
  }
  if (isObj(a) && isObj(b)) {
    const ka = Object.keys(a);
    const kb = Object.keys(b);
    return ka.length === kb.length && ka.every((k) => hasOwn(b, k) && jsonEqual(a[k], b[k]));
  }
  return false;
}

/** A deep copy of a plain JSON value (values inserted into the document must not alias each other). */
function cloneJson(v: unknown): unknown {
  if (Array.isArray(v)) return v.map(cloneJson);
  if (isObj(v)) {
    const out: Record<string, unknown> = {};
    for (const [k, x] of Object.entries(v)) out[k] = cloneJson(x);
    return out;
  }
  return v;
}

function addAt(root: unknown, tokens: readonly string[], value: unknown, i: number): void {
  const parent = parentOf(root, tokens, i);
  const last = tokens[tokens.length - 1] ?? '';
  if (Array.isArray(parent)) parent.splice(arrayIndex(last, parent.length, true, i), 0, value);
  else {
    checkKey(last, i);
    parent[last] = value;
  }
}

function removeAt(root: unknown, tokens: readonly string[], i: number): unknown {
  const parent = parentOf(root, tokens, i);
  const last = tokens[tokens.length - 1] ?? '';
  if (Array.isArray(parent)) return parent.splice(arrayIndex(last, parent.length, false, i), 1)[0];
  if (!hasOwn(parent, last)) throw new PatchError(i, `cannot remove missing ${toPointer(tokens)}`);
  const old = parent[last];
  // eslint-disable-next-line @typescript-eslint/no-dynamic-delete -- removing a document key is the operation
  delete parent[last];
  return old;
}

function replaceAt(root: unknown, tokens: readonly string[], value: unknown, i: number): void {
  const parent = parentOf(root, tokens, i);
  const last = tokens[tokens.length - 1] ?? '';
  if (Array.isArray(parent)) parent[arrayIndex(last, parent.length, false, i)] = value;
  else {
    if (!hasOwn(parent, last)) throw new PatchError(i, `cannot replace missing ${toPointer(tokens)}`);
    parent[last] = value;
  }
}

function isPrefix(prefix: readonly string[], of: readonly string[]): boolean {
  return prefix.length < of.length && prefix.every((t, k) => of[k] === t);
}

/**
 * Applies `ops` to `doc` and returns the new document (structurally shared;
 * `doc` is not modified). Throws {@link PatchError} on the first invalid op.
 * Ops whose path is the root (`""`) replace the whole document.
 */
export function applyPatch<T>(doc: T, ops: readonly PatchOp[]): T {
  let root: unknown = doc;
  // Root-level ops cannot run on a draft; split the list at each one.
  let start = 0;
  for (let i = 0; i <= ops.length; i++) {
    const op = ops[i];
    const atRoot = op?.path === '' && op.op !== 'test';
    if (i === ops.length || atRoot) {
      if (i > start) root = applyOnDraft(root, ops, start, i);
      if (op !== undefined && atRoot) root = applyRootOp(root, op, i);
      start = i + 1;
    }
  }
  return root as T;
}

function applyRootOp(root: unknown, op: PatchOp, i: number): unknown {
  switch (op.op) {
    case 'add':
    case 'replace':
      return cloneJson(op.value);
    case 'remove':
      throw new PatchError(i, 'cannot remove the document root');
    case 'move':
    case 'copy': {
      const from = parsePointer(op.from);
      return op.op === 'copy' ? cloneJson(getAt(root, from, i)) : getAt(root, from, i);
    }
    case 'test':
      return root;
  }
}

function applyOnDraft(root: unknown, ops: readonly PatchOp[], from: number, to: number): unknown {
  if (!isContainer(root)) {
    // Only `test` against the root can apply to a scalar root; anything deeper is invalid.
    for (let i = from; i < to; i++) {
      const op = ops[i];
      if (op?.op === 'test' && op.path === '') {
        if (!jsonEqual(root, op.value)) throw new PatchError(i, 'test failed at the root');
      } else {
        throw new PatchError(i, 'the document root is not a container');
      }
    }
    return root;
  }
  return produce(root, (draft: Draft<Container>) => {
    for (let i = from; i < to; i++) {
      const op = ops[i];
      if (op === undefined) continue;
      let tokens: string[];
      try {
        tokens = parsePointer(op.path);
      } catch (err) {
        throw new PatchError(i, err instanceof Error ? err.message : String(err));
      }
      switch (op.op) {
        case 'add':
          addAt(draft, tokens, cloneJson(op.value), i);
          break;
        case 'remove':
          removeAt(draft, tokens, i);
          break;
        case 'replace':
          replaceAt(draft, tokens, cloneJson(op.value), i);
          break;
        case 'move': {
          const fromTokens = parsePointer(op.from);
          if (isPrefix(fromTokens, tokens)) throw new PatchError(i, 'cannot move a value into itself');
          if (op.from === op.path) break;
          const v = removeAt(draft, fromTokens, i);
          addAt(draft, tokens, v, i);
          break;
        }
        case 'copy': {
          const v = getAt(draft, parsePointer(op.from), i);
          addAt(draft, tokens, cloneJson(snapshotValue(v)), i);
          break;
        }
        case 'test':
          if (!jsonEqual(snapshotValue(getAt(draft, tokens, i)), op.value)) {
            throw new PatchError(i, `test failed at ${op.path}`);
          }
          break;
      }
    }
  });
}

/** Plain value of a possibly-drafted subtree (for copy/test). */
function snapshotValue(v: unknown): unknown {
  return isContainer(v) ? JSON.parse(JSON.stringify(v)) : v;
}
