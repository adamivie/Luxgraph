import { describe, expect, it } from 'vitest';

import { demoDocument } from '../../../tests/mock-engine/demoProject';
import { groupOf, insertOwnerJson, mixerColor, mixerCommand, mixerPaths, readBlend, readMixer, readStrip } from './doc';

const FULL = {
  schema: 'luxgraph/mixer@1.0.0',
  tracks: {
    t1: {
      id: 't1',
      name: 'Wash',
      color: [255, 120, 40],
      kind: 'Content',
      mixer: { opacity: 0.8, intensity: 1.5, blend: 'Screen', mute: false, solo: true, fader_target: 'Intensity' },
      inserts: [
        { id: 'i1', name: 'Mirror', graph: 'g9', bypass: true, mix: 0.5 },
        { id: 'bad' },
        { id: 'i2', graph: 'g8' },
      ],
      sends: { b1: { amount: 0.3, tap: 'Pre', enabled: true }, b2: { amount: 0.6 } },
      scope: null,
      clip_slots: [
        { clip: { clip: 'c1', graph: 'g1', name: 'Plasma' }, has_stop: true },
        { clip: null, has_stop: false },
        { clip: { clip: 'c2', graph: 'g2', name: 'Fire' } },
      ],
    },
    grp: {
      id: 'grp',
      name: 'Roof',
      color: [60, 160, 255],
      kind: { Group: { children: ['t2', 't3'], folded: false } },
      mixer: { blend: 'Lighten' },
    },
    t2: { id: 't2', name: 'Left', kind: 'Content', clip_slots: [{ clip: null, has_stop: true }] },
    t3: { id: 't3', name: '', kind: 'Content' },
    orphan: { id: 'orphan', name: 'Unlisted', kind: 'Content' },
  },
  track_order: ['grp', 't1', 'ghost', 't1'],
  buses: {
    b2: { id: 'b2', name: 'Trails', color: [10, 20, 30], mixer: { opacity: 0.5 } },
    b1: { id: 'b1', name: 'Blur', inserts: [{ id: 'bi', name: 'Blur', graph: 'gb' }] },
  },
  master: { intensity: 0.9, bus_order: ['b1', 'b2', 'missing'], fade_to_black: { time_s: 4 } },
};

describe('readMixer', () => {
  it('orders tracks by track_order with group children after their group', () => {
    const m = readMixer(FULL);
    expect(m.tracks.map((t) => t.id)).toEqual(['grp', 't2', 't3', 't1', 'orphan']);
    expect(m.rows).toEqual([
      { id: 'grp', depth: 0 },
      { id: 't2', depth: 1 },
      { id: 't3', depth: 1 },
      { id: 't1', depth: 0 },
      { id: 'orphan', depth: 0 },
    ]);
    expect(m.groups.get('grp')).toEqual(['t2', 't3']);
    expect(m.scenes).toBe(3);
  });

  it('applies the serde defaults of the Rust model', () => {
    const m = readMixer(FULL);
    const t1 = m.tracks.find((t) => t.id === 't1');
    expect(t1?.mixer).toEqual({
      opacity: 0.8,
      intensity: 1.5,
      blend: 'Screen',
      mute: false,
      solo: true,
      solo_safe: false,
      fader_target: 'Intensity',
      evaluate_when_muted: false,
    });
    expect(t1?.inserts).toEqual([
      { id: 'i1', name: 'Mirror', graph: 'g9', bypass: true, mix: 0.5 },
      { id: 'i2', name: '', graph: 'g8', bypass: false, mix: 1 },
    ]);
    expect(t1?.sends['b2']).toEqual({ amount: 0.6, tap: 'Post', enabled: true });
    expect(t1?.clip_slots[2]).toEqual({ clip: { clip: 'c2', graph: 'g2', name: 'Fire' }, has_stop: true });
    expect(t1?.clip_slots[1]?.has_stop).toBe(false);
    const t3 = m.tracks.find((t) => t.id === 't3');
    expect(t3?.name).toBe('Track t3');
    expect(t3?.mixer.blend).toBe('Add');
    expect(m.tracks.find((t) => t.id === 'grp')?.mixer.blend).toBe('Max');
  });

  it('reads buses in bus_order and the master', () => {
    const m = readMixer(FULL);
    expect(m.buses.map((b) => b.id)).toEqual(['b1', 'b2']);
    expect(m.buses[0]?.inserts).toEqual([{ id: 'bi', name: 'Blur', graph: 'gb', bypass: false, mix: 1 }]);
    expect(m.buses[1]?.mixer.opacity).toBe(0.5);
    expect(m.master).toEqual({ intensity: 0.9, inserts: [], bus_order: ['b1', 'b2'], fade_to_black: { time_s: 4 } });
  });

  it('hides children of folded groups from the rows but keeps them in tracks', () => {
    const doc = structuredClone(FULL);
    doc.tracks.grp.kind.Group.folded = true;
    const m = readMixer(doc);
    expect(m.folded.has('grp')).toBe(true);
    expect(m.rows.map((r) => r.id)).toEqual(['grp', 't1', 'orphan']);
    expect(m.tracks).toHaveLength(5);
  });

  it('survives cycles, garbage and the empty document', () => {
    const cyc = {
      tracks: {
        a: { kind: { Group: { children: ['b'] } } },
        b: { kind: { Group: { children: ['a'] } } },
      },
      track_order: ['a'],
    };
    expect(readMixer(cyc).tracks.map((t) => t.id)).toEqual(['a', 'b']);
    expect(readMixer(null)).toMatchObject({ tracks: [], buses: [], scenes: 0, master: { intensity: 1 } });
    expect(readMixer({ tracks: 5, buses: 'x', master: [] }).tracks).toEqual([]);
  });

  it('reads the M1 demo project', () => {
    const m = readMixer(demoDocument()['mixer']);
    expect(m.tracks.map((t) => t.name)).toEqual(['Wash', 'Beams', 'Strobe']);
    expect(m.tracks[0]?.mixer.opacity).toBe(0.8);
    expect(m.tracks[0]?.mixer.blend).toBe('Normal');
    expect(m.buses).toEqual([]);
    expect(m.scenes).toBe(0);
  });
});

describe('mixer helpers', () => {
  it('reads blend aliases and strips', () => {
    expect(readBlend('Over')).toBe('Normal');
    expect(readBlend('Darken')).toBe('Min');
    expect(readBlend('Bogus')).toBe('Add');
    expect(readStrip(undefined).opacity).toBe(1);
  });

  it('builds document and live paths', () => {
    expect(mixerPaths.trackStrip('t1', 'solo')).toBe('/mixer/tracks/t1/mixer/solo');
    expect(mixerPaths.trackParam('t1', 'opacity')).toBe('/tracks/t1/mixer/opacity');
    expect(mixerPaths.busStrip('b1', 'mute')).toBe('/mixer/buses/b1/mixer/mute');
    expect(mixerPaths.insertField({ kind: 'master' }, 2, 'bypass')).toBe('/mixer/master/inserts/2/bypass');
    expect(mixerPaths.sendField({ kind: 'bus', id: 'b1' }, 'b2', 'amount')).toBe('/mixer/buses/b1/sends/b2/amount');
    expect(mixerPaths.groupFolded('g/x')).toBe('/mixer/tracks/g~1x/kind/Group/folded');
  });

  it('serialises owners and commands as lux-commands expects', () => {
    expect(insertOwnerJson({ kind: 'master' })).toEqual({ kind: 'master' });
    expect(insertOwnerJson({ kind: 'track', id: 't1' })).toEqual({ kind: 'track', id: 't1' });
    expect(mixerCommand({ op: 'set_send', owner: { kind: 'track', id: 't1' }, bus: 'b1', send: null })).toEqual({
      kind: 'mixer',
      args: { op: 'set_send', owner: { kind: 'track', id: 't1' }, bus: 'b1', send: null },
    });
    expect(mixerCommand({ op: 'move_track', track: 't1', to: 0 })).toEqual({
      kind: 'mixer',
      args: { op: 'move_track', track: 't1', to: 0 },
    });
  });

  it('formats colours and reads group kinds', () => {
    expect(mixerColor([255, 120, 40])).toBe('#ff7828');
    expect(groupOf('Content')).toBeNull();
    expect(groupOf({ Group: { children: ['a', 3] } })).toEqual({ children: ['a'], folded: false });
  });
});
