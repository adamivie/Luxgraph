import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { type PatchOp } from '@/net';

import { applyPatch, jsonEqual, PatchError, parsePointer, toPointer } from './patch';

describe('JSON pointer', () => {
  it('parses and escapes RFC 6901 tokens', () => {
    expect(parsePointer('')).toEqual([]);
    expect(parsePointer('/a~1b/c~0d/0')).toEqual(['a/b', 'c~d', '0']);
    expect(toPointer(['a/b', 'c~d', 0])).toBe('/a~1b/c~0d/0');
    expect(() => parsePointer('a')).toThrow(/invalid JSON pointer/);
    expect(() => applyPatch({}, [{ op: 'add', path: 'a', value: 1 }])).toThrow(PatchError);
  });
});

describe('applyPatch (RFC 6902)', () => {
  const doc = { a: { b: 1, list: [1, 2, 3] }, s: 'x' };

  it('applies add/remove/replace without mutating the input', () => {
    const out = applyPatch(doc, [
      { op: 'add', path: '/a/c', value: { d: 1 } },
      { op: 'replace', path: '/a/b', value: 2 },
      { op: 'remove', path: '/s' },
      { op: 'add', path: '/a/list/1', value: 9 },
      { op: 'add', path: '/a/list/-', value: 4 },
      { op: 'remove', path: '/a/list/0' },
    ]);
    expect(out).toEqual({ a: { b: 2, c: { d: 1 }, list: [9, 2, 3, 4] } });
    expect(doc).toEqual({ a: { b: 1, list: [1, 2, 3] }, s: 'x' });
    // Structural sharing is preserved for untouched subtrees.
    const out2 = applyPatch(doc, [{ op: 'replace', path: '/s', value: 'y' }]);
    expect(out2.a).toBe(doc.a);
  });

  it('applies move, copy and test', () => {
    const out = applyPatch(doc, [
      { op: 'copy', from: '/a/b', path: '/b' },
      { op: 'move', from: '/a/list', path: '/list' },
      { op: 'test', path: '/b', value: 1 },
    ]);
    expect(out).toEqual({ a: { b: 1 }, s: 'x', b: 1, list: [1, 2, 3] });
    expect(() => applyPatch(doc, [{ op: 'test', path: '/s', value: 'nope' }])).toThrow(PatchError);
  });

  it('handles root operations', () => {
    expect(applyPatch(doc, [{ op: 'replace', path: '', value: { z: 1 } }])).toEqual({ z: 1 });
  });

  it('rejects invalid targets', () => {
    expect(() => applyPatch(doc, [{ op: 'remove', path: '/missing' }])).toThrow(PatchError);
    expect(() => applyPatch(doc, [{ op: 'replace', path: '/a/list/7', value: 0 }])).toThrow(PatchError);
    expect(() => applyPatch(doc, [{ op: 'add', path: '/a/list/01', value: 0 }])).toThrow(PatchError);
    expect(() => applyPatch(doc, [{ op: 'add', path: '/x/y', value: 0 }])).toThrow(PatchError);
    expect(() => applyPatch(doc, [{ op: 'add', path: '/__proto__', value: { polluted: true } }])).toThrow(PatchError);
    expect(({} as Record<string, unknown>)['polluted']).toBeUndefined();
  });

  it('is atomic: a failing op leaves the input unchanged', () => {
    expect(() =>
      applyPatch(doc, [
        { op: 'replace', path: '/s', value: 'changed' },
        { op: 'remove', path: '/nope' },
      ]),
    ).toThrow(PatchError);
    expect(doc.s).toBe('x');
  });

  it('jsonEqual compares structurally', () => {
    expect(jsonEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 2 }] })).toBe(true);
    expect(jsonEqual({ a: 1 }, { a: 1, b: undefined })).toBe(false);
    expect(jsonEqual([1], { 0: 1 })).toBe(false);
  });

  it('property: replaying random add/replace/remove sequences matches a reference model', () => {
    const key = fc.constantFrom('a', 'b', 'c', 'd~', 'e/f');
    const opArb = fc.tuple(fc.constantFrom('add', 'replace', 'remove'), key, fc.integer({ min: -5, max: 5 }));
    fc.assert(
      fc.property(fc.array(opArb, { maxLength: 30 }), (ops) => {
        let doc: Record<string, number> = {};
        const model = new Map<string, number>();
        for (const [op, k, v] of ops) {
          const path = toPointer([k]);
          const has = model.has(k);
          const patch: PatchOp =
            op === 'remove' ? { op, path } : { op: op === 'replace' && !has ? 'add' : op, path, value: v };
          if (patch.op === 'remove' && !has) {
            expect(() => applyPatch(doc, [patch])).toThrow(PatchError);
            continue;
          }
          doc = applyPatch(doc, [patch]);
          if (patch.op === 'remove') model.delete(k);
          else model.set(k, v);
        }
        expect(doc).toEqual(Object.fromEntries(model));
      }),
    );
  });
});
