import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createStudioStore } from '@/state';

import { createFakeDesktopHost } from '../../../tests/unit/support/fakeDesktopHost';
import { memoryPrefsBackend, Prefs, PREF_KEYS } from '../prefs/prefs';
import { createShellServices, ShellProvider } from '../services';
import { ConnectionPanel } from './ConnectionPanel';

const CHROME_MAC =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_4) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36';

function renderPanel(opts: { readonly prefs?: Prefs; readonly desktop?: boolean } = {}) {
  const prefs = opts.prefs ?? new Prefs(memoryPrefsBackend());
  const services = createShellServices({
    store: createStudioStore(),
    prefs,
    platform: 'other',
    desktop: opts.desktop === true ? createFakeDesktopHost() : null,
    connectionFactory: () => {
      throw new Error('the panel does not connect in these tests');
    },
  });
  const view = render(
    <ShellProvider services={services}>
      <ConnectionPanel />
    </ShellProvider>,
  );
  return { prefs, view };
}

function withUserAgent(ua: string, run: () => void): void {
  const original = Object.getOwnPropertyDescriptor(navigator, 'userAgent');
  Object.defineProperty(navigator, 'userAgent', { value: ua, configurable: true });
  try {
    run();
  } finally {
    if (original === undefined) Reflect.deleteProperty(navigator, 'userAgent');
    else Object.defineProperty(navigator, 'userAgent', original);
  }
}

describe('first-run "Name this Studio" (web)', () => {
  it('asks on the first visit, pre-filled with the browser and OS, and saves on "Use this name"', () => {
    withUserAgent(CHROME_MAC, () => {
      const { prefs } = renderPanel();
      const form = screen.getByRole('form', { name: 'Name this Studio' });
      const field = screen.getByRole('textbox', { name: 'Your name' });
      expect(form.dataset['prompt']).toBe('true');
      expect(field).toHaveValue('Chrome on macOS');
      fireEvent.click(screen.getByRole('button', { name: 'Use this name' }));
      expect(prefs.get(PREF_KEYS.displayName, (v) => v, null)).toBe('Chrome on macOS');
      expect(prefs.get(PREF_KEYS.namePrompted, (v) => v, null)).toBe(true);
      // The prompt is over; the plain field keeps the name.
      expect(screen.queryByRole('button', { name: 'Use this name' })).toBeNull();
      expect(screen.getByRole('form', { name: 'Your name' })).toBeInTheDocument();
      expect(screen.getByRole('textbox', { name: 'Your name' })).toHaveValue('Chrome on macOS');
    });
  });

  it('Enter in the field saves a typed name', () => {
    const { prefs } = renderPanel();
    const field = screen.getByRole('textbox', { name: 'Your name' });
    fireEvent.change(field, { target: { value: '  FOH editor ' } });
    fireEvent.submit(field);
    expect(prefs.get(PREF_KEYS.displayName, (v) => v, null)).toBe('FOH editor');
  });

  it('refuses an empty or invalid name while asking, and "Not now" keeps the default', () => {
    const { prefs } = renderPanel();
    const field = screen.getByRole('textbox', { name: 'Your name' });
    fireEvent.change(field, { target: { value: '   ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Use this name' }));
    expect(screen.getByText('Enter a name, or choose Not now.')).toBeInTheDocument();
    expect(field).toHaveAttribute('aria-invalid', 'true');
    fireEvent.change(field, { target: { value: 'tab\there' } });
    fireEvent.click(screen.getByRole('button', { name: 'Use this name' }));
    expect(screen.getByText('Remove control characters (tabs, line breaks).')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Not now' }));
    expect(prefs.get(PREF_KEYS.namePrompted, (v) => v, null)).toBe(true);
    expect(prefs.get(PREF_KEYS.displayName, (v) => v, null)).toBeNull();
    const plain = screen.getByRole('textbox', { name: 'Your name' });
    expect(plain).toHaveValue('');
    expect(plain.getAttribute('placeholder')).toMatch(/^Studio [0-9a-f]{4}$/);
  });

  it('does not ask again once answered, nor when a name is saved', async () => {
    const answered = new Prefs(memoryPrefsBackend({ [PREF_KEYS.namePrompted]: true }));
    await answered.load();
    const named = new Prefs(memoryPrefsBackend({ [PREF_KEYS.displayName]: 'Lighting' }));
    await named.load();
    const first = renderPanel({ prefs: answered });
    expect(screen.queryByRole('button', { name: 'Not now' })).toBeNull();
    first.view.unmount();
    renderPanel({ prefs: named });
    expect(screen.queryByRole('button', { name: 'Not now' })).toBeNull();
    expect(screen.getByRole('textbox', { name: 'Your name' })).toHaveValue('Lighting');
  });
});

describe('desktop default name', () => {
  it('never asks; the placeholder is "<computer> Studio"', async () => {
    const prefs = new Prefs(memoryPrefsBackend({ [PREF_KEYS.computerName]: 'FOH-Mac' }));
    await prefs.load();
    renderPanel({ prefs, desktop: true });
    expect(screen.queryByRole('button', { name: 'Not now' })).toBeNull();
    expect(screen.getByRole('textbox', { name: 'Your name' })).toHaveAttribute('placeholder', 'FOH-Mac Studio');
  });
});
