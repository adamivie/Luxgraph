import { describe, expect, it } from 'vitest';

import { readStage } from './read';
import { renderSelection } from './selection';
import { evaluateSelection, globMatch, parseSelectionText } from './selectionText';

const { doc } = readStage({
  props: {
    a: { id: 'a', name: 'Roof left', model: { type: 'Line', nodes: 10 }, tags: ['roof'] },
    b: { id: 'b', name: 'Roof right', model: { type: 'Line', nodes: 10 }, tags: ['roof'] },
    c: { id: 'c', name: 'Mega tree', model: { type: 'Tree' }, tags: [] },
  },
  groups: { g: { id: 'g', name: 'Front', members: [{ kind: 'emitter', id: { Prop: 'c' } }] } },
});

function parse(text: string) {
  const r = parseSelectionText(text, doc);
  if (!r.ok) throw new Error(`${String(r.error.offset)}: ${r.error.message}`);
  return r.expr;
}

describe('selection text', () => {
  it('round-trips the canonical text', () => {
    for (const text of [
      'all',
      'tag:roof',
      'prop:"Roof left"',
      'prop:"Roof*"',
      'tag:roof - prop:"Roof left"',
      'tag:roof & !model:Tree',
      '(tag:roof | group:"Front") & model:Line',
      'prop:"Mega tree"[0..10]',
      'region(0, 0, 0, 1, 2, 3)',
    ])
      expect(renderSelection(parse(text), doc)).toBe(text);
  });

  it('applies precedence: or < diff < and', () => {
    expect(parse('tag:roof - prop:"Roof left" | model:Tree')).toEqual({
      Or: [{ Diff: [{ Tag: 'roof' }, { Emitter: { Prop: 'a' } }] }, { ModelType: 'Tree' }],
    });
  });

  it('reports errors with offsets', () => {
    expect(parseSelectionText('tag:roof &', doc)).toEqual({
      ok: false,
      error: { offset: 10, len: 0, message: 'expected a selection term' },
    });
    const r = parseSelectionText('prop:"Nope"', doc);
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.error.message).toBe('no prop named "Nope"');
    const k = parseSelectionText('colour:red', doc);
    expect(!k.ok && k.error.offset).toBe(0);
  });

  it('evaluates to props', () => {
    expect([...evaluateSelection(parse('tag:roof'), doc)].sort()).toEqual(['a', 'b']);
    expect([...evaluateSelection(parse('all - group:"Front"'), doc)].sort()).toEqual(['a', 'b']);
    expect([...evaluateSelection(parse('prop:"*right" | model:Tree'), doc)].sort()).toEqual(['b', 'c']);
    expect([...evaluateSelection(parse('!tag:roof'), doc)]).toEqual(['c']);
  });

  it('matches globs with escapes', () => {
    expect(globMatch('Roof*', 'Roof left')).toBe(true);
    expect(globMatch('R?of*', 'Roof')).toBe(true);
    expect(globMatch('a\\*', 'a*')).toBe(true);
    expect(globMatch('a\\*', 'ab')).toBe(false);
  });
});
