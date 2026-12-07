/**
 * Device health from the `devices` topic (01 §10.4), keyed by device id. The
 * subscription lives while a view that needs it is mounted; it is re-acquired
 * by the client after reconnects.
 */

import { useEffect, useState } from 'react';

import { type StateColor } from '@/design';

import { useEngine } from '../services';
import { type DeviceHealth, type DeviceHealthState, parseDeviceHealth } from './requests';

export function useDeviceHealth(): ReadonlyMap<string, DeviceHealth> {
  const { connection } = useEngine();
  const [health, setHealth] = useState<ReadonlyMap<string, DeviceHealth>>(() => new Map());
  useEffect(() => {
    if (connection === null) return;
    const { client } = connection;
    const offNote = client.onNotification((method, params) => {
      if (method !== 'devices') return;
      const records = parseDeviceHealth(params);
      if (records.length === 0) return;
      setHealth((prev) => {
        const next = new Map(prev);
        for (const r of records) next.set(r.device, r);
        return next;
      });
    });
    const unsubscribe = client.subscribe({ topic: 'devices' });
    return () => {
      offNote();
      unsubscribe();
      setHealth(new Map());
    };
  }, [connection]);
  return health;
}

/** Chip colour + label for a device health state (04 §12.2). */
export function healthChip(
  state: DeviceHealthState | null,
  enabled: boolean,
): { readonly state: StateColor; readonly label: string } {
  if (!enabled) return { state: 'ghost', label: 'Disabled' };
  switch (state) {
    case null:
    case 'Unknown':
      return { state: 'info', label: 'No report' };
    case 'Online':
      return { state: 'ok', label: 'Online' };
    case 'SendOnly':
      return { state: 'ok', label: 'Sending' };
    case 'Degraded':
      return { state: 'warn', label: 'Degraded' };
    case 'Stale':
      return { state: 'warn', label: 'Stale' };
    case 'Offline':
      return { state: 'error', label: 'Offline' };
    case 'Disabled':
      return { state: 'ghost', label: 'Disabled' };
  }
}
