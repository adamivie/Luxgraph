import { describe, expect, it } from 'vitest';

import { deleteNodePresetCommand, readNodePresets, saveNodePresetCommand } from './nodePresetDoc';

const VIEW = {
  project: {
    name: 'p',
    node_presets: {
      P2: { id: 'P2', ty: 'gen.plasma', name: 'Fast', values: { speed: 2 } },
      P1: { id: 'P1', ty: 'gen.plasma', name: 'Reset scale', tags: ['calm', 3], values: { scale: null } },
      P3: { id: 'P3', ty: 'fx.fade', name: 'Half', values: { amount: 0.5 } },
      BAD: { id: 'OTHER', ty: 'fx.fade', name: 'id mismatch' },
      BAD2: { id: 'BAD2', ty: 'fx.fade', name: 'bad value', values: { x: Number.NaN } },
    },
  },
};

describe('node presets in the document (M1c-C1 X4)', () => {
  it('reads the library in order, skipping malformed entries', () => {
    const all = readNodePresets(VIEW);
    expect(all.map((p) => p.id)).toEqual(['P2', 'P1', 'P3']);
    expect(all[1]).toEqual({
      id: 'P1',
      ty: 'gen.plasma',
      name: 'Reset scale',
      tags: ['calm'],
      values: { scale: null },
    });
    expect(readNodePresets(VIEW, 'gen.plasma').map((p) => p.name)).toEqual(['Fast', 'Reset scale']);
  });

  it('reads nothing from a project without a library', () => {
    expect(readNodePresets({ project: { name: 'p' } })).toEqual([]);
    expect(readNodePresets(null)).toEqual([]);
  });

  it('builds the project commands', () => {
    const p = { id: 'P9', ty: 'gen.plasma', name: 'N', tags: [], values: { speed: 1 } };
    expect(saveNodePresetCommand(p)).toEqual({
      kind: 'project',
      args: { op: 'save_node_preset', preset: { id: 'P9', ty: 'gen.plasma', name: 'N', values: { speed: 1 } } },
    });
    expect(saveNodePresetCommand({ ...p, tags: ['a'] }, 0)).toEqual({
      kind: 'project',
      args: {
        op: 'save_node_preset',
        preset: { id: 'P9', ty: 'gen.plasma', name: 'N', values: { speed: 1 }, tags: ['a'] },
        index: 0,
      },
    });
    expect(deleteNodePresetCommand('P9')).toEqual({
      kind: 'project',
      args: { op: 'delete_node_preset', preset: 'P9' },
    });
  });
});
