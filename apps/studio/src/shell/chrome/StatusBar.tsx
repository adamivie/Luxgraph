import { type Ref } from 'react';
import { useStore } from 'zustand';

import { useFxMode } from '@/design';
import { Link } from '@/router';

import { displayChord } from '../commands/keys';
import { EngineSidecarChip } from '../desktop/EngineSidecarChip';
import { usePresence } from '../engine/presence';
import { useEngine, useServices } from '../services';
import * as css from './chrome.css';

/** Status bar (07 §6.1): endpoint, session, document revision, pending edits, view settings. */
export interface StatusBarProps {
  /** The footer element (the toast stack sits just above it). */
  readonly ref?: Ref<HTMLElement>;
}

export function StatusBar({ ref }: StatusBarProps = {}) {
  const services = useServices();
  const { url } = useEngine();
  const session = useStore(services.store, (s) => s.conn.session);
  const rev = useStore(services.store, (s) => s.doc.rev);
  const pending = useStore(services.store, (s) => s.doc.pending.length);
  const project = useStore(services.store, (s) => s.status.engine?.project ?? null);
  const fx = useFxMode();
  const clients = usePresence().length;
  const paletteKey = services.registry.keysOf('palette.open')[0];
  return (
    <footer ref={ref} className={css.statusBar} aria-label="Status bar">
      <span className={css.statusItem} title="Engine endpoint">
        {url ?? 'not connected'}
      </span>
      {session !== null && (
        <span className={css.statusItem} title="Session role">
          {session.role}
        </span>
      )}
      <span className={css.statusItem} title="Document revision">
        rev {rev === null ? '—' : String(rev)}
      </span>
      {pending > 0 && (
        <span className={css.statusItem} title="Edits waiting for the engine">
          {String(pending)} pending
        </span>
      )}
      {clients > 0 && (
        <span className={css.statusItem} title="Clients connected to the engine" data-testid="clients-count">
          clients {String(clients)}
        </span>
      )}
      {project !== null && (
        <span className={css.statusItem} title="Project path">
          {project}
        </span>
      )}
      <span className={css.spacer} />
      {services.desktop !== null && <EngineSidecarChip host={services.desktop} />}
      {fx === 'low' && <span className={css.statusItem}>Low FX</span>}
      {paletteKey !== undefined && (
        <span className={css.statusItem}>{displayChord(paletteKey, services.platform)} Commands</span>
      )}
      <Link to="/design" className={css.statusLink}>
        Design system
      </Link>
    </footer>
  );
}
