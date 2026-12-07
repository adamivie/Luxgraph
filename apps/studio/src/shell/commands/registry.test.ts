import { describe, expect, it, vi } from 'vitest';

import { type ActionCtx, CommandRegistry, hasPermission, type UiAction } from './registry';

const ctx = (over: Partial<ActionCtx> = {}): ActionCtx => ({
  mode: 'perform',
  connected: true,
  permissions: ['doc.edit', 'live.*'],
  canUndo: true,
  canRedo: false,
  ...over,
});

const action = (over: Partial<UiAction> & Pick<UiAction, 'id'>): UiAction => ({
  label: over.id,
  group: 'edit',
  run: () => undefined,
  ...over,
});

describe('hasPermission', () => {
  it('matches exact grants and wildcards', () => {
    expect(hasPermission(['doc.edit'], 'doc.edit')).toBe(true);
    expect(hasPermission(['live.*'], 'live.transport')).toBe(true);
    expect(hasPermission(['live.*'], 'output.blackout')).toBe(false);
    expect(hasPermission(['*'], 'project.save')).toBe(true);
    expect(hasPermission([], 'read')).toBe(false);
  });
});

describe('CommandRegistry', () => {
  it('registers, lists and unregisters actions and notifies subscribers', () => {
    const r = new CommandRegistry();
    const listener = vi.fn();
    r.subscribe(listener);
    const v0 = r.getVersion();
    const off = r.register([action({ id: 'a' }), action({ id: 'b' })]);
    expect(r.list().map((a) => a.id)).toEqual(['a', 'b']);
    expect(r.getVersion()).toBeGreaterThan(v0);
    off();
    expect(r.list()).toEqual([]);
    expect(listener).toHaveBeenCalledTimes(2);
  });

  it('rejects duplicate ids and malformed default keys', () => {
    const r = new CommandRegistry();
    r.register(action({ id: 'a' }));
    expect(() => r.register(action({ id: 'a' }))).toThrow(/already registered/);
    expect(() => r.register(action({ id: 'b', defaultKeys: ['Hyper+Q'] }))).toThrow();
    expect(r.get('b')).toBeUndefined();
  });

  it('runs only enabled actions (when + permission)', async () => {
    const r = new CommandRegistry();
    const run = vi.fn();
    r.register([
      action({ id: 'undo', run, when: (c) => c.canUndo, permission: 'doc.edit' }),
      action({ id: 'save', run, permission: 'project.save' }),
    ]);
    expect(await r.run('undo', ctx())).toBe('ran');
    expect(await r.run('undo', ctx({ canUndo: false }))).toBe('disabled');
    expect(await r.run('save', ctx())).toBe('disabled');
    expect(await r.run('nope', ctx())).toBe('unknown');
    expect(run).toHaveBeenCalledTimes(1);
  });

  it('resolves keys with mode-scoped bindings before global ones and skips disabled actions', () => {
    const r = new CommandRegistry();
    r.register([
      action({ id: 'global.t', defaultKeys: ['T'] }),
      action({ id: 'perform.t', defaultKeys: ['t'], scope: ['perform', 'arrange'] }),
      action({ id: 'off', defaultKeys: ['Mod+K'], when: () => false }),
      action({ id: 'on', defaultKeys: ['Mod+K'] }),
    ]);
    expect(r.resolveKey('T', ctx())?.id).toBe('perform.t');
    expect(r.resolveKey('T', ctx({ mode: 'stage' }))?.id).toBe('global.t');
    expect(r.resolveKey('Mod+K', ctx())?.id).toBe('on');
    expect(r.resolveKey('Mod+J', ctx())).toBeNull();
  });

  it('applies user key overrides (rebind and unbind)', () => {
    const r = new CommandRegistry();
    r.register([action({ id: 'a', defaultKeys: ['Mod+A'] }), action({ id: 'b', defaultKeys: ['Mod+B'] })]);
    r.setKeyOverrides(
      new Map([
        ['a', ['shift+mod+a']],
        ['b', []],
      ]),
    );
    expect(r.keysOf('a')).toEqual(['Mod+Shift+A']);
    expect(r.resolveKey('Mod+Shift+A', ctx())?.id).toBe('a');
    expect(r.resolveKey('Mod+A', ctx())).toBeNull();
    expect(r.resolveKey('Mod+B', ctx())).toBeNull();
  });

  it('reports conflicting bindings within the same scope level only', () => {
    const r = new CommandRegistry();
    r.register([
      action({ id: 'x', defaultKeys: ['Mod+X'] }),
      action({ id: 'y', defaultKeys: ['Mod+X'] }),
      action({ id: 'g', defaultKeys: ['T'] }),
      action({ id: 'm', defaultKeys: ['T'], scope: 'perform' }),
    ]);
    expect(r.conflicts()).toEqual([{ chord: 'Mod+X', actions: ['x', 'y'] }]);
  });

  it('lists actions in the palette unless hidden or not permitted', () => {
    const r = new CommandRegistry();
    const hidden = action({ id: 'h', hidden: true });
    const save = action({ id: 's', permission: 'project.save' });
    expect(r.isListed(hidden, ctx())).toBe(false);
    expect(r.isListed(save, ctx())).toBe(false);
    // Offline: permissions are unknown, so the action is listed (disabled).
    expect(r.isListed(save, ctx({ connected: false, permissions: [] }))).toBe(true);
  });
});
