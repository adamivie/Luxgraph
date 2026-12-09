import { describe, expect, it } from 'vitest';

import { type Controller } from './doc';
import { propsOfPsus } from './power';

const port = (index: number, zone: string | null, props: readonly string[]) => ({
  index,
  output: zone === null ? {} : { zone },
  runs: props.map((p) => ({ String: { emitter: { Prop: p }, string: 0, nodes: null, mirror: false } })),
});

describe('propsOfPsus', () => {
  it('maps PSUs to the props of the ports on their zones', () => {
    const controllers = {
      c1: {
        ports: [port(0, 'z1', ['a', 'b']), port(1, 'z2', ['c']), port(2, null, ['d'])],
      },
      c2: { ports: [port(0, 'z1', ['e']), port(1, 'unknown', ['f'])] },
    } as unknown as Readonly<Record<string, Controller>>;
    const zones = [
      { id: 'z1', psu: 'p1' },
      { id: 'z2', psu: 'p2' },
    ];
    expect([...propsOfPsus({ controllers }, zones, new Set(['p1']))].sort()).toEqual(['a', 'b', 'e']);
    expect([...propsOfPsus({ controllers }, zones, new Set(['p2']))]).toEqual(['c']);
    expect(propsOfPsus({ controllers }, zones, new Set()).size).toBe(0);
  });
});
