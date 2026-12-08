import { useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';

import { Dialog } from './Dialog';

type ActEnv = typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean };

function Probe() {
  const second = useRef<HTMLButtonElement>(null);
  return (
    <Dialog
      title="Probe"
      onClose={() => undefined}
      initialFocus={second}
      footer={
        <>
          <button type="button">First</button>
          <button type="button" ref={second}>
            Second
          </button>
        </>
      }
    >
      body
    </Dialog>
  );
}

describe('Dialog', () => {
  const env = globalThis as ActEnv;
  const saved = env.IS_REACT_ACT_ENVIRONMENT;
  afterEach(() => {
    if (saved === undefined) delete env.IS_REACT_ACT_ENVIRONMENT;
    else env.IS_REACT_ACT_ENVIRONMENT = saved;
    document.body.innerHTML = '';
  });

  it('has moved focus by the time the dialog node appears, even when opened outside act', async () => {
    // Opened from an async callback (the desktop quit request does this): React commits the
    // DOM and runs passive effects later. Whoever sees the dialog appear (a MutationObserver,
    // as Testing Library's findBy*, or the next paint) must already see the focus inside it.
    env.IS_REACT_ACT_ENVIRONMENT = false;
    const host = document.createElement('div');
    document.body.append(host);
    const focusedWhenSeen = new Promise<string | null>((resolve) => {
      const mo = new MutationObserver(() => {
        if (document.querySelector('[role="dialog"]') === null) return;
        mo.disconnect();
        resolve(document.activeElement?.textContent ?? null);
      });
      mo.observe(document.body, { childList: true, subtree: true });
    });
    const root = createRoot(host);
    root.render(<Probe />);
    expect(await focusedWhenSeen).toBe('Second');
    root.unmount();
  });
});
