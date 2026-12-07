import { useMemo } from 'react';
import { useStore } from 'zustand';

import { Banner } from '@/design';

import { deriveBanners } from '../status/banners';
import { useEngine, useServices } from '../services';
import * as css from './chrome.css';

/** Condition banners over the still-usable workspace (07 §21.1, §4.2). */
export function BannerStack() {
  const services = useServices();
  const { everLive } = useEngine();
  const conn = useStore(services.store, (s) => s.conn.state);
  const status = useStore(services.store, (s) => s.status.engine);
  const banners = useMemo(() => deriveBanners({ conn, everLive, status }), [conn, everLive, status]);
  if (banners.length === 0) return null;
  return (
    <div className={css.banners}>
      {banners.map((b) => (
        <Banner
          key={b.kind}
          severity={b.severity}
          message={b.message}
          {...(b.action === 'retry'
            ? {
                action: {
                  label: 'Retry now',
                  run: () => {
                    services.host.connection?.client.retryNow();
                  },
                },
              }
            : b.action === 'connection'
              ? {
                  action: {
                    label: 'Connection…',
                    run: () => {
                      services.ui.getState().setConnectionOpen(true);
                    },
                  },
                }
              : {})}
        />
      ))}
    </div>
  );
}
