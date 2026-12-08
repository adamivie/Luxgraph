import { describe, expect, it } from 'vitest';

import { GRAPH_OUTPUT_NODE_TYPE } from '@/model';

import { demoDocument } from '../../../../tests/unit/support/m1aEngine';
import { hasGraph, hasTrack } from './awaitDoc';
import { contentTracks, newGraphCommand, newGraphJson, nextGraphName, playOnTrackPlan } from './playOnTrack';

const ids = { clip: 'c-new', track: 't-new' };

describe('nextGraphName', () => {
  it('returns the first unused "Graph N"', () => {
    expect(nextGraphName([])).toBe('Graph 1');
    expect(nextGraphName([{ name: 'Graph 1' }, { name: 'Graph 3' }])).toBe('Graph 2');
    expect(nextGraphName([{ name: 'Look 1' }], 'Look')).toBe('Look 2');
  });
});

describe('newGraphJson', () => {
  it('is a Content graph holding only its output node', () => {
    const g = newGraphJson('g9', 'Graph 9', 'o1') as {
      kind: string;
      name: string;
      nodes: Record<string, { ty: string; label: string }>;
      edges: Record<string, unknown>;
    };
    expect(g.kind).toBe('Content');
    expect(g.name).toBe('Graph 9');
    expect(Object.keys(g.nodes)).toEqual(['o1']);
    expect(g.nodes['o1']?.ty).toBe(GRAPH_OUTPUT_NODE_TYPE);
    expect(g.nodes['o1']?.label).toBe('Out');
    expect(g.edges).toEqual({});
  });

  it('wraps it in one add_graph graph command', () => {
    const c = newGraphCommand('g9', 'Graph 9', 'o1') as { kind: string; args: { op: string } };
    expect(c.kind).toBe('graph');
    expect(c.args.op).toBe('add_graph');
  });
});

describe('playOnTrackPlan', () => {
  const view = demoDocument();

  it('lists content tracks in mixer order', () => {
    expect(contentTracks(view).map((t) => t.id)).toEqual(['t1', 't2', 't3']);
  });

  it('adds a new track whose first slot holds the clip', () => {
    const plan = playOnTrackPlan(view, 'g1', 'Plasma', { kind: 'new', name: '  Look  ' }, ids);
    expect(plan).not.toBeNull();
    expect(plan?.track).toBe('t-new');
    expect(plan?.slot).toBe(0);
    expect(plan?.trackName).toBe('Look');
    expect(plan?.ownerLabel).toBe('Look › Plasma');
    expect(plan?.commands).toHaveLength(1);
    const args = (plan?.commands[0] as { args: { op: string; track: Record<string, unknown> } }).args;
    expect(args.op).toBe('add_track');
    expect(args.track['clip_slots']).toEqual([
      { clip: { clip: 'c-new', graph: 'g1', name: 'Plasma' }, has_stop: true },
    ]);
    expect(args.track['autoplay']).toBeUndefined();
  });

  it('names an unnamed new track after the clip and can autoplay it', () => {
    const plan = playOnTrackPlan(view, 'g1', 'Plasma', { kind: 'new', name: '' }, ids, true);
    expect(plan?.trackName).toBe('Plasma');
    const args = (plan?.commands[0] as { args: { track: Record<string, unknown> } }).args;
    expect(args.track['autoplay']).toBe(0);
  });

  it('appends a slot to an existing track, and sets autoplay to it when asked', () => {
    const plain = playOnTrackPlan(view, 'g1', 'Plasma', { kind: 'track', track: 't2' }, ids);
    expect(plain?.slot).toBe(0);
    expect(plain?.trackName).toBe('Beams');
    expect(plain?.commands.map((c) => c.kind)).toEqual(['mixer']);
    const auto = playOnTrackPlan(view, 'g1', 'Plasma', { kind: 'track', track: 't2' }, ids, true);
    expect(auto?.commands).toHaveLength(2);
    expect(auto?.commands[1]).toEqual({ kind: 'set', args: { path: '/mixer/tracks/t2/autoplay', value: 0 } });
  });

  it('is null for a track that does not exist', () => {
    expect(playOnTrackPlan(view, 'g1', 'Plasma', { kind: 'track', track: 'nope' }, ids)).toBeNull();
  });
});

describe('document readiness predicates', () => {
  it('recognises graphs and tracks in a view', () => {
    const view = demoDocument();
    expect(hasGraph('g1')(view)).toBe(true);
    expect(hasGraph('g2')(view)).toBe(false);
    expect(hasTrack('t1')(view)).toBe(true);
    expect(hasTrack('t9')(view)).toBe(false);
    expect(hasTrack('t1')(null)).toBe(false);
  });
});
