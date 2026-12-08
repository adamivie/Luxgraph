import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { renderShell } from '../../../tests/unit/support/shellHarness';
import { snapshotFileName, snapshotJson, snapshotReadiness } from './snapshot';

describe('document snapshot (W1)', () => {
  it('names the file by rev and writes {rev, doc}', () => {
    expect(snapshotFileName(42)).toBe('luxgraph-doc-rev42.json');
    expect(JSON.parse(snapshotJson(3, { a: 1 }))).toEqual({ rev: 3, doc: { a: 1 } });
  });

  it('saves the mirror, which equals the engine document after edits', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
    });
    await waitFor(() => {
      expect(snapshotReadiness(h.services.store.getState()).ok).toBe(true);
    });
    const r = snapshotReadiness(h.services.store.getState());
    if (!r.ok) throw new Error(r.reason);
    expect(r.rev).toBe(h.m1a.engine.rev);
    expect(r.doc).toEqual(h.m1a.engine.doc);

    const blobs: Blob[] = [];
    const create = vi.spyOn(URL, 'createObjectURL').mockImplementation((b: Blob | MediaSource) => {
      if (b instanceof Blob) blobs.push(b);
      return 'blob:snapshot';
    });
    const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    const input = await screen.findByRole('combobox');
    fireEvent.change(input, { target: { value: 'download document snapshot' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(await screen.findByText(`Saved luxgraph-doc-rev${String(r.rev)}.json.`)).toBeInTheDocument();
    const text = await blobs[0]?.text();
    expect(JSON.parse(text ?? 'null')).toEqual({ rev: r.rev, doc: h.m1a.engine.doc });
    create.mockRestore();
    revoke.mockRestore();
  });

  it('is unavailable while an edit is in flight, and before a document is loaded', async () => {
    const h = renderShell({ path: '/perform' });
    const before = snapshotReadiness(h.services.store.getState());
    expect(before).toEqual({ ok: false, reason: 'No document is loaded yet.' });
    await h.connect();
    await waitFor(() => {
      expect(snapshotReadiness(h.services.store.getState()).ok).toBe(true);
    });
    const s = h.services.store.getState();
    const op = { seq: 7, sentAt: 0, label: 'Mute Wash', status: 'sent', appliedRev: null } as const;
    expect(snapshotReadiness({ ...s, doc: { ...s.doc, pending: [op] } })).toEqual({
      ok: false,
      reason: '1 edit is still on the way to the engine; try again in a moment.',
    });
  });

  it('turns available in an open palette once the edit in flight settles, and Enter then saves', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    await waitFor(() => {
      expect(snapshotReadiness(h.services.store.getState()).ok).toBe(true);
    });
    const op = { seq: 7, sentAt: 0, label: 'Mute Wash', status: 'sent', appliedRev: null } as const;
    const { store } = h.services;
    store.setState((s) => ({ doc: { ...s.doc, pending: [op] } }));

    const create = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:snapshot');
    const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    const input = await screen.findByRole('combobox');
    fireEvent.change(input, { target: { value: 'download document snapshot' } });
    const option = screen.getByRole('option', { name: /Download document snapshot/ });
    expect(option).toHaveAttribute('aria-disabled', 'true');
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(screen.getByRole('combobox')).toBe(input);
    expect(create).not.toHaveBeenCalled();

    // The edit lands while the palette stays open: nothing else re-renders it.
    act(() => {
      store.setState((s) => ({ doc: { ...s.doc, pending: [] } }));
    });
    expect(screen.getByRole('option', { name: /Download document snapshot/ })).not.toHaveAttribute('aria-disabled');
    fireEvent.keyDown(input, { key: 'Enter' });
    const rev = h.services.store.getState().doc.rev;
    expect(await screen.findByText(`Saved luxgraph-doc-rev${String(rev)}.json.`)).toBeInTheDocument();
    expect(screen.queryByRole('combobox')).toBeNull();
    create.mockRestore();
    revoke.mockRestore();
  });

  it('is not run from an open palette when it turned unavailable after the last render', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    await waitFor(() => {
      expect(snapshotReadiness(h.services.store.getState()).ok).toBe(true);
    });
    const create = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:snapshot');
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    const input = await screen.findByRole('combobox');
    fireEvent.change(input, { target: { value: 'download document snapshot' } });
    expect(screen.getByRole('option', { name: /Download document snapshot/ })).not.toHaveAttribute('aria-disabled');
    // An edit goes out between the render and the key press (no re-render in between).
    const op = { seq: 8, sentAt: 0, label: 'Mute Wash', status: 'sent', appliedRev: null } as const;
    const { store } = h.services;
    const s = store.getState();
    const getState = vi.spyOn(store, 'getState').mockReturnValue({ ...s, doc: { ...s.doc, pending: [op] } });
    fireEvent.keyDown(input, { key: 'Enter' });
    getState.mockRestore();
    expect(create).not.toHaveBeenCalled();
    expect(screen.getByRole('combobox')).toBe(input);
    create.mockRestore();
  });
});
