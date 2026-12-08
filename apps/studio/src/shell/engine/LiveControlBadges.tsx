/**
 * The badges of a live-bound control (07 §4.7, §7.3): "Held by …" while
 * another client has just taken the gesture over, and the interactive `L Live`
 * badge while the engine holds a live override. Activating the live badge
 * sends `live.release {path}` (the value returns to the document value); its
 * menu offers "Keep as default" (`live.capture {scope}`: the live value
 * becomes the document value, one undo entry), hidden while the show lock
 * binds this session (07 §8.7).
 */

import { type ReactNode } from 'react';

import { HolderChip, LiveBadge } from '@/design';
import { type LiveCaptureParams, type LiveReleaseParams } from '@/net';

import { useContextMenu } from '../menus/Menu';
import { useServices } from '../services';
import { reportFailure } from './calls';
import { type LiveParamBinding } from './useLiveParam';
import { useShowLockState } from './useShowLockState';

export interface LiveControlBadgesProps {
  readonly binding: Pick<LiveParamBinding, 'param' | 'live' | 'holder'>;
  /** The control's name ("Master intensity"). */
  readonly label: string;
  readonly size?: 'default' | 'show';
}

export function LiveControlBadges({ binding, label, size = 'default' }: LiveControlBadgesProps): ReactNode {
  const services = useServices();
  const { lockedOut } = useShowLockState();
  const call = (method: string, params: LiveReleaseParams | LiveCaptureParams, what: string): void => {
    const client = services.host.connection?.client;
    if (client === undefined) {
      services.toasts.push({ severity: 'warn', message: `${what}: not connected to the engine.`, key: 'live:offline' });
      return;
    }
    client.request(method, params).catch((err: unknown) => {
      reportFailure(services.toasts, err, what);
    });
  };
  const release = (): void => {
    call('live.release', { path: binding.param }, `Release ${label}`);
  };
  const menu = useContextMenu(`${label} live override`, () => [
    { label: 'Release live value', onSelect: release },
    ...(lockedOut
      ? []
      : [
          {
            label: 'Keep as default',
            onSelect: () => {
              call('live.capture', { scope: binding.param, label: `Keep ${label}` }, `Keep ${label}`);
            },
          },
        ]),
  ]);
  if (binding.holder === null && !binding.live) return null;
  return (
    <>
      {binding.holder !== null && <HolderChip name={binding.holder.name} clientId={binding.holder.by} />}
      {binding.live && <LiveBadge label={label} onRelease={release} menu={menu} size={size} />}
    </>
  );
}
