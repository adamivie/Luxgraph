import { describe, expect, it } from 'vitest';

import { bestScore, fuzzyScore, pushRecent, recencyBoost } from '../commands/fuzzy';
import { type ActionCtx, CommandRegistry, type UiAction } from '../commands/registry';
import { type ControllerView, type TrackView } from '../engine/docModel';
import { collectItems, parseQuery, rankItems } from './items';

const ctx: ActionCtx = {
  mode: 'perform',
  connected: true,
  permissions: ['doc.edit', 'live.*'],
  canUndo: true,
  canRedo: false,
};

const act = (over: Partial<UiAction> & Pick<UiAction, 'id' | 'label'>): UiAction => ({
  group: 'edit',
  run: () => undefined,
  ...over,
});

const track = (id: string, name: string): TrackView => ({
  id,
  name,
  color: '#ff0000',
  mixer: { opacity: 1, intensity: 1, blend: 'Normal', mute: false, solo: false },
});

const controller: ControllerView = {
  id: 'c1',
  name: 'Stage left',
  enabled: true,
  endpoint: '10.0.0.21:6454',
  protocol: 'Art-Net',
  ports: 2,
};

function setup() {
  const registry = new CommandRegistry();
  registry.register([
    act({ id: 'edit.undo', label: 'Undo', defaultKeys: ['Mod+Z'], keywords: ['revert'] }),
    act({ id: 'edit.redo', label: 'Redo', when: (c) => c.canRedo }),
    act({ id: 'file.save', label: 'Save project', group: 'file', permission: 'project.save' }),
    act({ id: 'palette.open', label: 'Command palette', hidden: true }),
    act({ id: 'transport.tap', label: 'Tap tempo', group: 'session', scope: ['perform'] }),
  ]);
  return collectItems({
    registry,
    ctx,
    tracks: [track('t1', 'Wash'), track('t2', 'Beams')],
    controllers: [controller],
  });
}

describe('fuzzy scoring', () => {
  it('matches subsequences, prefers word starts and substrings', () => {
    expect(fuzzyScore('xyz', 'Undo')).toBeNull();
    const sub = fuzzyScore('save', 'Save project');
    const seq = fuzzyScore('sp', 'Save project');
    expect(sub?.indices).toEqual([0, 1, 2, 3]);
    expect(seq?.indices).toEqual([0, 5]);
    expect((sub?.score ?? 0) > (seq?.score ?? 0)).toBe(true);
    expect((fuzzyScore('pro', 'Save project')?.score ?? 0) > (fuzzyScore('roj', 'Save project')?.score ?? 0)).toBe(
      true,
    );
  });

  it('weights secondary texts lower and boosts recent items', () => {
    const label = bestScore('undo', ['Undo', 'revert']);
    const keyword = bestScore('revert', ['Undo', 'revert']);
    expect(label?.indices).toEqual([0, 1, 2, 3]);
    expect(keyword?.indices).toEqual([]);
    expect(recencyBoost(['a', 'b'], 'a')).toBe(1.5);
    expect(recencyBoost(['a', 'b'], 'z')).toBe(1);
    expect(pushRecent(['a', 'b', 'c'], 'c', 2)).toEqual(['c', 'a']);
  });
});

describe('palette items', () => {
  it('parses provider prefixes', () => {
    expect(parseQuery('> undo')).toEqual({ scope: 'actions', text: ' undo' });
    expect(parseQuery('@wash')).toEqual({ scope: 'entities', text: 'wash' });
    expect(parseQuery('#opacity')).toEqual({ scope: 'params', text: 'opacity' });
    expect(parseQuery('/tracks')).toEqual({ scope: 'paths', text: '/tracks' });
    expect(parseQuery('undo')).toEqual({ scope: 'all', text: 'undo' });
  });

  it('collects listed actions, tracks, mixer parameters and controllers', () => {
    const items = setup();
    const keys = items.map((i) => i.key);
    expect(keys).toContain('action:edit.undo');
    expect(keys).not.toContain('action:palette.open');
    expect(keys).not.toContain('action:file.save');
    expect(keys).toContain('track:t1');
    expect(keys).toContain('param:/tracks/t1/mixer/opacity');
    expect(keys).toContain('controller:c1');
    expect(items.find((i) => i.key === 'action:edit.redo')?.disabled).toBe(true);
    expect(items.find((i) => i.key === 'action:edit.undo')?.chord).toBe('Mod+Z');
  });

  it('ranks by match quality, sinks disabled actions and honours filters', () => {
    const items = setup();
    expect(rankItems(items, 'undo', 'perform', [])[0]?.item.key).toBe('action:edit.undo');
    const doMatches = rankItems(items, 'do', 'perform', []).map((r) => r.item.key);
    expect(doMatches[0]).toBe('action:edit.undo');
    // Disabled (Redo with nothing to redo) sinks below every enabled match.
    expect(doMatches.at(-1)).toBe('action:edit.redo');
    expect(rankItems(items, '@wash', 'perform', []).map((r) => r.item.key)).toEqual(['track:t1']);
    const params = rankItems(items, '#beams opacity', 'perform', []);
    expect(params[0]?.item.key).toBe('param:/tracks/t2/mixer/opacity');
    expect(rankItems(items, '/tracks/t1/mixer/m', 'perform', []).map((r) => r.item.key)).toEqual([
      'param:/tracks/t1/mixer/mute',
    ]);
    expect(rankItems(items, '10.0.0', 'output', [])[0]?.item.key).toBe('controller:c1');
  });

  it('lists recent items first for an empty query and hides parameters', () => {
    const items = setup();
    const ranked = rankItems(items, '', 'perform', ['track:t2', 'action:transport.tap']);
    expect(ranked.slice(0, 2).map((r) => r.item.key)).toEqual(['track:t2', 'action:transport.tap']);
    expect(ranked.some((r) => r.item.kind === 'param')).toBe(false);
    expect(ranked.at(-1)?.item.key).toBe('action:edit.redo');
  });
});
