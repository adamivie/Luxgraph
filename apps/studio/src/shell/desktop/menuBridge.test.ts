import { describe, expect, it, vi } from 'vitest';

import { createStudioStore } from '@/state';

import menuRs from '../../../src-tauri/src/menu.rs?raw';
import { attached, createFakeDesktopHost } from '../../../tests/unit/support/fakeDesktopHost';
import { createBuiltinActions } from '../commands/builtins';
import { createShellServices } from '../services';
import { bridgeMenus, menuStateOf } from './menuBridge';

function setup() {
  const host = createFakeDesktopHost(attached('ws://127.0.0.1:7700/ws'));
  const store = createStudioStore();
  const services = createShellServices({
    store,
    platform: 'other',
    desktop: host,
    connectionFactory: () => {
      throw new Error('no connection in this test');
    },
  });
  const navigate = vi.fn<(path: string) => void>();
  services.registry.register(createBuiltinActions({ services, navigate }));
  return { host, store, services, navigate };
}

/** Studio command ids the native menu sends (`src-tauri/src/menu.rs` `MENU_ITEMS`). */
function nativeMenuIds(): string[] {
  const items = menuRs.slice(menuRs.indexOf('pub const MENU_ITEMS'), menuRs.indexOf('pub mod shell_ids'));
  return [...items.matchAll(/item\(\s*"([^"]+)"/g)].map((m) => m[1] ?? '');
}

describe('native menu bridge', () => {
  it('every native menu item is a registered Studio command', () => {
    const { services } = setup();
    const ids = nativeMenuIds();
    expect(ids.length).toBeGreaterThan(20);
    expect(ids.filter((id) => services.registry.get(id) === undefined)).toEqual([]);
  });

  it('runs menu commands through the registry and warns once about unknown ids', async () => {
    const { host, services, navigate } = setup();
    const off = bridgeMenus(host, services);
    host.fireMenu('mode.output');
    await vi.waitFor(() => {
      expect(navigate).toHaveBeenCalledWith('/output');
    });
    host.fireMenu('nope');
    host.fireMenu('nope');
    await vi.waitFor(() => {
      expect(services.toasts.visible().filter((t) => t.message.includes('(nope)'))).toHaveLength(1);
    });
    off();
    host.fireMenu('mode.stage');
    await Promise.resolve();
    expect(navigate).not.toHaveBeenCalledWith('/stage');
  });

  it('pushes the menu state on start and only when it changes', () => {
    const { host, services, store } = setup();
    const off = bridgeMenus(host, services);
    expect(host.menuStates).toEqual([{ canUndo: false, canRedo: false, connected: false, showMode: false }]);
    store.getState().setMode('show');
    store.getState().setMode('show');
    expect(host.menuStates).toHaveLength(2);
    expect(host.menuStates[1]).toEqual(menuStateOf(services));
    expect(host.menuStates[1]?.showMode).toBe(true);
    off();
    store.getState().setMode('stage');
    expect(host.menuStates).toHaveLength(2);
  });
});
