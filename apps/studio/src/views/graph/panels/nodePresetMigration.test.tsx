import { act, screen, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { memoryPrefsBackend, Prefs } from '@/shell';

import { demoGraphs } from '../../../../tests/mock-engine/mockGraph';
import { demoDocument } from '../../../../tests/unit/support/m1aEngine';
import { renderShell } from '../../../../tests/unit/support/shellHarness';
import { LAST_GRAPH_PREF } from '../GraphMode';
import {
  IMPORT_LABEL,
  migratedProjects,
  NODE_PRESETS_MIGRATED_PREF,
  NODE_PRESETS_PREF,
  runNodePresetMigration,
} from './nodePresets';

// M1c-C1 X4: the per-window preset library is imported into each project once, as one undo entry,
// skipping presets the project already has, and only when the session may edit.

const LEGACY = [
  { id: 'old1', ty: 'lux.fx.brightness@1', name: 'Bright', tags: [], values: { amount: 2 } },
  { id: 'old2', ty: 'lux.fx.hue_shift@1', name: 'Warm', tags: ['warm'], values: { shift: 0.1 } },
];

function shell(opts: { existing?: boolean; permissions?: readonly string[]; features?: readonly string[] } = {}) {
  const prefs = new Prefs(memoryPrefsBackend());
  prefs.set(LAST_GRAPH_PREF, 'g2');
  prefs.set(NODE_PRESETS_PREF, LEGACY);
  const base = demoDocument();
  const project = {
    ...(base['project'] as Record<string, unknown>),
    id: 'P1',
    ...(opts.existing === true ? { node_presets: { k: { ...LEGACY[0], id: 'k' } } } : {}),
  };
  return {
    prefs,
    h: renderShell({
      path: '/content',
      prefs,
      engine: {
        doc: { ...base, project, graphs: demoGraphs() },
        ...(opts.permissions === undefined ? {} : { permissions: opts.permissions }),
        ...(opts.features === undefined ? {} : { features: opts.features }),
      },
    }),
  };
}

function storedPresets(h: ReturnType<typeof renderShell>): Record<string, { name: string; id: string }> {
  return (
    (h.m1a.engine.doc['project'] as { node_presets?: Record<string, { name: string; id: string }> }).node_presets ?? {}
  );
}

describe('node preset migration (X4)', () => {
  it('imports the legacy library once per project as one undo entry, with fresh ids', async () => {
    const { h, prefs } = shell();
    await h.connect();
    await waitFor(() => {
      expect(Object.values(storedPresets(h)).map((p) => p.name)).toEqual(['Bright', 'Warm']);
    });
    expect(Object.keys(storedPresets(h))).not.toContain('old1');
    expect(h.m1a.undoLabels()).toEqual([IMPORT_LABEL]);
    expect(migratedProjects(prefs)).toEqual(['P1']);
    expect(await screen.findByText('Imported 2 node presets into this project.')).toBeInTheDocument();
    // Never twice: the marker holds the project.
    await act(async () => {
      expect(await runNodePresetMigration(h.services)).toBeNull();
    });
    expect(h.m1a.undoLabels()).toEqual([IMPORT_LABEL]);
    // The prefs library stays as the source for other projects.
    expect(prefs.get(NODE_PRESETS_PREF, (r) => (Array.isArray(r) ? r : undefined), [])).toHaveLength(2);
  });

  it('skips presets the project already has', async () => {
    const { h } = shell({ existing: true });
    await h.connect();
    await waitFor(() => {
      expect(
        Object.values(storedPresets(h))
          .map((p) => p.name)
          .sort(),
      ).toEqual(['Bright', 'Warm']);
    });
    expect(Object.keys(storedPresets(h))).toHaveLength(2);
  });

  it('does not run without edit permission or without the feature', async () => {
    const ro = shell({ permissions: ['doc.read'] });
    await ro.h.connect();
    await act(async () => {
      expect(await runNodePresetMigration(ro.h.services)).toBeNull();
    });
    expect(ro.prefs.get(NODE_PRESETS_MIGRATED_PREF, () => undefined, 'unset')).toBe('unset');
    expect(storedPresets(ro.h)).toEqual({});
  });

  it('does not run against an engine without node_presets.v1', async () => {
    const old = shell({ features: ['patches.v1', 'binary.v1'] });
    await old.h.connect();
    await act(async () => {
      expect(await runNodePresetMigration(old.h.services)).toBeNull();
    });
    expect(storedPresets(old.h)).toEqual({});
  });
});
