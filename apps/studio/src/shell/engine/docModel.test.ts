import { describe, expect, it } from 'vitest';

import { demoDocument } from '../../../tests/unit/support/m1aEngine';
import {
  colorFromDoc,
  controllersOf,
  graphsOf,
  masterIntensityOf,
  paths,
  setCommand,
  summarize,
  tracksOf,
  writeAtPointer,
} from './docModel';
import { errorMessage, parseDeviceHealth } from './requests';
import { isHistoryList, isSaveReport, LuxRpcError } from '@/net';

describe('document model (M1a canonical document)', () => {
  const doc = demoDocument();

  it('reads tracks in track_order with colours and mixer strips', () => {
    const tracks = tracksOf(doc['mixer'], '#000000');
    expect(tracks.map((t) => t.name)).toEqual(['Wash', 'Beams', 'Strobe']);
    expect(tracks[0]).toMatchObject({
      id: 't1',
      color: '#ff7828',
      mixer: { opacity: 0.8, intensity: 1, blend: 'Normal', mute: false },
    });
    expect(masterIntensityOf(doc['mixer'])).toBe(1);
    expect(
      tracksOf({ tracks: { z: {}, a: { name: 'A' } }, track_order: ['missing'] }, '#123456').map((t) => [
        t.id,
        t.name,
        t.color,
      ]),
    ).toEqual([
      ['a', 'A', '#123456'],
      ['z', 'Track z', '#123456'],
    ]);
  });

  it('reads controllers with endpoint and protocol', () => {
    expect(controllersOf(doc['stage'])).toEqual([
      { id: 'c1', name: 'Stage left', enabled: true, endpoint: '10.0.0.21:6454', protocol: 'Art-Net', ports: 2 },
      { id: 'c2', name: 'Backdrop', enabled: false, endpoint: 'Virtual', protocol: 'DDP', ports: 1 },
    ]);
  });

  it('reads the internally tagged protocol settings the engine sends', () => {
    const one = (protocol: unknown) =>
      controllersOf({ controllers: { c: { output: { protocol } } }, controller_order: ['c'] })[0]?.protocol;
    expect(one({ type: 'Sacn', cid: '00000000-0000-0000-0000-000000000000', transport: 'Unicast' })).toBe('sACN');
    expect(one({ type: 'ArtNet', dest: 'Endpoint', sync: true })).toBe('Art-Net');
    expect(one({ type: 'Ddp', data_type: 'Rgb8' })).toBe('DDP');
    expect(one({ type: 'Kinet' })).toBe('Kinet');
    expect(one({ ArtNet: {} })).toBe('—');
    expect(one('Ddp')).toBe('—');
    expect(one(undefined)).toBe('—');
  });

  it('summarizes and lists graphs', () => {
    expect(summarize(doc)).toEqual({ projectName: 'Demo Show', props: 1, controllers: 2, graphs: 1, tracks: 3 });
    expect(summarize(null).projectName).toBeNull();
    expect(graphsOf(doc)).toEqual([{ id: 'g1', name: 'Plasma', kind: 'Content' }]);
  });

  it('converts colours and builds snake_case set commands on document paths', () => {
    expect(colorFromDoc([0, 128, 255])).toBe('#0080ff');
    expect(colorFromDoc('red')).toBeNull();
    expect(paths.trackMixerDoc('t1', 'mute')).toBe('/mixer/tracks/t1/mixer/mute');
    expect(paths.trackMixerParam('t1', 'opacity')).toBe('/tracks/t1/mixer/opacity');
    expect(setCommand(paths.trackMixerDoc('t1', 'mute'), true)).toEqual({
      kind: 'set',
      args: { path: '/mixer/tracks/t1/mixer/mute', value: true },
    });
  });

  it('predicts writes at a pointer without creating parents or touching prototypes', () => {
    const draft = structuredClone(doc);
    writeAtPointer(draft, '/mixer/tracks/t2/mixer/solo', true);
    writeAtPointer(draft, '/mixer/tracks/missing/mixer/solo', true);
    writeAtPointer(draft, '/__proto__/polluted', true);
    expect(tracksOf(draft['mixer'], '#000000')[1]?.mixer.solo).toBe(true);
    expect((draft['mixer'] as { tracks: Record<string, unknown> }).tracks['missing']).toBeUndefined();
    expect(({} as Record<string, unknown>)['polluted']).toBeUndefined();
  });
});

describe('request results', () => {
  it('parses history items', () => {
    expect(
      isHistoryList([
        { id: 1, label: 'Mute', origin: { client: 3, kind: 'studio-web', user: 'ana' }, at_ms: 5, redo: false },
      ]),
    ).toBe(true);
    expect(isHistoryList([{ id: 'bad' }])).toBe(false);
  });

  it('parses save reports and device health payloads', () => {
    expect(
      isSaveReport({
        save_id: 's',
        rev: 4,
        files_written: 2,
        files_deleted: 0,
        bytes: 10,
        duration: { secs: 0, nanos: 5 },
      }),
    ).toBe(true);
    expect(isSaveReport({ save_id: 's', rev: 4 })).toBe(false);
    expect(isSaveReport(null)).toBe(false);
    expect(parseDeviceHealth({ Health: { device: 'c1', state: 'Online', reasons: [], fps: 40 } })).toEqual([
      { device: 'c1', state: 'Online', reasons: [], fps: 40, rttMs: null },
    ]);
    expect(
      parseDeviceHealth({
        devices: [
          { device: 'c2', state: 'Degraded', reasons: [{ PacketLoss: {} }, 'Late'] },
          { device: 'x', state: 'Weird' },
        ],
      }),
    ).toEqual([{ device: 'c2', state: 'Degraded', reasons: ['PacketLoss', 'Late'], fps: null, rttMs: null }]);
  });

  it('maps errors to user-facing messages', () => {
    expect(errorMessage(LuxRpcError.client('NotConnected', 'x'), 'Save')).toBe('Save: not connected to the engine.');
    expect(errorMessage(new Error('boom'), 'Save')).toContain('boom');
  });
});
