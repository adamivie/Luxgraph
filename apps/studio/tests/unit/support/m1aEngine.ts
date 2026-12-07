/**
 * M1a protocol emulation over the scaffold MockEngine, for shell tests (unit
 * and e2e). The MockEngine speaks the 07 test subset (`Set` commands, live
 * paths equal to document paths); the real M1a engine (`lux-api`) uses
 * snake_case commands (`{"kind":"set"}`), document paths under `/mixer/…` and
 * parameter paths under `/tracks/…`, and serves undo history and project
 * methods. This layer adds exactly that through the MockEngine's public
 * test controls (`overrides`, `injectPatch`, `notifyAll`, `getAt`, `live`).
 */

import { MockEngine, type MockEngineOptions, RpcFailure } from '../../mock-engine/MockEngine';

type Json = unknown;

function isRec(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function clone<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

/** A small M1a-shaped project: three tracks, two controllers. */
export function demoDocument(): Record<string, Json> {
  const track = (id: string, name: string, color: [number, number, number], opacity: number) => ({
    id,
    name,
    color,
    source: null,
    mixer: { opacity, intensity: 1, blend: 'Normal', mute: false, solo: false },
  });
  return {
    project: { name: 'Demo Show', notes: '' },
    stage: {
      props: { p1: { id: 'p1', name: 'Truss' } },
      controllers: {
        c1: {
          id: 'c1',
          name: 'Stage left',
          enabled: true,
          transport: { Udp: { ip: '10.0.0.21', port: 6454 } },
          output: { protocol: { ArtNet: {} } },
          ports: [{}, {}],
        },
        c2: {
          id: 'c2',
          name: 'Backdrop',
          enabled: false,
          transport: 'Virtual',
          output: { protocol: 'Ddp' },
          ports: [{}],
        },
      },
      controller_order: ['c1', 'c2'],
    },
    graphs: { g1: { name: 'Plasma', kind: 'Content' } },
    mixer: {
      tracks: {
        t1: track('t1', 'Wash', [255, 120, 40], 0.8),
        t2: track('t2', 'Beams', [60, 160, 255], 1),
        t3: track('t3', 'Strobe', [240, 240, 255], 0.5),
      },
      track_order: ['t1', 't2', 't3'],
      master: { intensity: 1 },
    },
    assets: {},
  };
}

interface Op {
  readonly op: 'add' | 'replace' | 'remove';
  readonly path: string;
  readonly value?: Json;
}

interface Entry {
  readonly id: number;
  readonly label: string;
  readonly client: number;
  readonly at: number;
  readonly forward: readonly Op[];
  readonly inverse: readonly Op[];
}

/** `/tracks/{t}/mixer/{field}` → `/mixer/tracks/{t}/mixer/{field}`; `/master/intensity` → `/mixer/master/intensity`. */
export function docPathOfParam(param: string): string | null {
  if (/^\/tracks\/[^/]+\/mixer\/[a-z_]+$/.test(param)) return `/mixer${param}`;
  if (param === '/master/intensity') return '/mixer/master/intensity';
  return null;
}

export interface M1aEngine {
  readonly engine: MockEngine;
  /** Engine status as published (mutate with {@link M1aEngine.setStatus}). */
  status(): Json;
  setStatus(patch: Record<string, Json>): void;
  /** Undo stack labels, oldest first. */
  undoLabels(): string[];
}

export interface M1aOptions extends MockEngineOptions {
  readonly permissions?: readonly string[];
}

export function createM1aEngine(opts: M1aOptions = {}): M1aEngine {
  const engine = new MockEngine({ ...opts, doc: opts.doc ?? demoDocument() });
  const undo: Entry[] = [];
  const redo: Entry[] = [];
  let nextEntry = 1;
  const seqResults = new Map<string, Json>();
  const gestures = new Map<string, { readonly paths: readonly string[]; readonly client: number }>();
  let status: Record<string, Json> = {
    version: '0.1.0-mock',
    project: 'demo.luxproj',
    doc_rev: engine.rev,
    epoch: 1,
    dirty: false,
    armed: false,
    blackout: false,
    render_stalled: false,
    compiling: false,
    render_hz: 60,
  };

  const clientOf = (conn: { readonly session: { readonly clientId: number } | null }): number =>
    conn.session?.clientId ?? 0;

  const publishHistory = (): void => {
    const top = undo[undo.length - 1];
    engine.notifyAll('history.changed', {
      can_undo: undo.length > 0,
      can_redo: redo.length > 0,
      top_label: top?.label ?? null,
    });
  };

  const publishStatus = (): void => {
    status = { ...status, doc_rev: engine.rev };
    engine.notifyAll('engine.status', status);
  };

  /** Ops that set `path` to `value`, and their inverse against the current document. */
  const setOps = (path: string, value: Json): { forward: Op; inverse: Op } => {
    const before = engine.getAt(path);
    return before === undefined
      ? { forward: { op: 'add', path, value }, inverse: { op: 'remove', path } }
      : { forward: { op: 'replace', path, value }, inverse: { op: 'replace', path, value: clone(before) } };
  };

  const commit = (
    forward: readonly Op[],
    inverse: readonly Op[],
    label: string,
    client: number,
    record: boolean,
  ): number => {
    const patch = engine.injectPatch(forward, { client, kind: 'studio-web', label });
    if (record) {
      undo.push({ id: nextEntry++, label, client, at: Date.now(), forward, inverse: [...inverse].reverse() });
      redo.length = 0;
      publishHistory();
    }
    status = { ...status, dirty: true };
    publishStatus();
    return patch.rev;
  };

  const requireRec = (params: unknown): Record<string, unknown> => (isRec(params) ? params : {});
  /** M1a `GestureBegin.gesture` / `GestureEnd.gesture` are `u64`: serde rejects strings. */
  const gestureId = (p: Record<string, unknown>): string => {
    const g = p['gesture'];
    if (typeof g !== 'number' || !Number.isSafeInteger(g) || g < 0) {
      throw new RpcFailure(-32602, 'invalid params: gesture must be a u64', { code: 'InvalidParams' });
    }
    return String(g);
  };

  engine.overrides.set('cmd.apply', (params, conn) => {
    const p = requireRec(params);
    const client = clientOf(conn);
    const key = `${String(client)}:${String(p['seq'])}`;
    const cached = seqResults.get(key);
    if (cached !== undefined) return cached;
    const commands = Array.isArray(p['commands']) ? p['commands'] : [];
    const forward: Op[] = [];
    const inverse: Op[] = [];
    commands.forEach((cmd, index) => {
      if (!isRec(cmd) || cmd['kind'] !== 'set' || !isRec(cmd['args']) || typeof cmd['args']['path'] !== 'string') {
        throw new RpcFailure(-32602, 'unsupported command', {
          code: 'InvalidParams',
          message: 'unsupported command',
          path: null,
        });
      }
      const path = cmd['args']['path'];
      const value = cmd['args']['value'];
      if (isRec(value) && value['__reject'] === true) {
        throw new RpcFailure(-32010, 'validation failed', {
          code: 'ValidationFailed',
          index,
          reason: { Other: { message: 'rejected by test' } },
        });
      }
      const ops = setOps(path, value);
      forward.push(ops.forward);
      inverse.push(ops.inverse);
    });
    const label = typeof p['label'] === 'string' ? p['label'] : 'Edit';
    const rev = commit(forward, inverse, label, client, p['undo'] !== 'skip');
    const result = { rev, created: [], undo_entry: rev, diagnostics: [] };
    seqResults.set(key, result);
    return result;
  });

  engine.overrides.set('gesture.begin', (params, conn) => {
    const p = requireRec(params);
    const paths = Array.isArray(p['paths']) ? p['paths'].map(String) : [];
    gestures.set(gestureId(p), { paths, client: clientOf(conn) });
    return { owned: paths.map(() => true), preempted: [] };
  });

  engine.overrides.set('gesture.end', (params) => {
    const p = requireRec(params);
    const id = gestureId(p);
    const g = gestures.get(id);
    gestures.delete(id);
    if (g === undefined) return {};
    for (const path of g.paths) engine.live.delete(path);
    if (p['commit'] !== true || !isRec(p['final'])) return {};
    const forward: Op[] = [];
    const inverse: Op[] = [];
    for (const [param, value] of Object.entries(p['final'])) {
      const doc = g.paths.includes(param) ? docPathOfParam(param) : null;
      if (doc === null) continue;
      const ops = setOps(doc, value);
      forward.push(ops.forward);
      inverse.push(ops.inverse);
    }
    if (forward.length === 0) return {};
    const rev = commit(forward, inverse, 'Adjust mixer', g.client, true);
    return { undo_entry: rev };
  });

  const step = (
    from: Entry[],
    to: Entry[],
    ops: (e: Entry) => readonly Op[],
    method: string,
  ): { rev: number; entry: number } => {
    const e = from.pop();
    if (e === undefined)
      throw new RpcFailure(-32004, `nothing to ${method}`, { code: 'NotFound', what: 'history', id: '' });
    const patch = engine.injectPatch(ops(e), {
      client: 0,
      kind: 'engine',
      label: `${method === 'undo' ? 'Undo' : 'Redo'} ${e.label}`,
    });
    to.push(e);
    publishHistory();
    publishStatus();
    return { rev: patch.rev, entry: e.id };
  };

  engine.overrides.set('undo', () => step(undo, redo, (e) => e.inverse, 'undo'));
  engine.overrides.set('redo', () => step(redo, undo, (e) => e.forward, 'redo'));

  engine.overrides.set('history.list', (params) => {
    const p = requireRec(params);
    const limit = typeof p['limit'] === 'number' ? p['limit'] : 100;
    const item = (e: Entry, isRedo: boolean) => ({
      id: e.id,
      label: e.label,
      origin: { client: e.client, kind: 'studio-web' },
      at_ms: e.at,
      redo: isRedo,
    });
    return [...undo.map((e) => item(e, false)), ...[...redo].reverse().map((e) => item(e, true))].slice(-limit);
  });

  engine.overrides.set('history.jump', (params) => {
    const p = requireRec(params);
    const target = Number(p['entry']);
    let rev = engine.rev;
    if (undo.some((e) => e.id === target)) {
      while (undo[undo.length - 1]?.id !== target) rev = step(undo, redo, (e) => e.inverse, 'undo').rev;
    } else if (redo.some((e) => e.id === target)) {
      while (undo[undo.length - 1]?.id !== target) rev = step(redo, undo, (e) => e.forward, 'redo').rev;
    } else {
      throw new RpcFailure(-32004, 'no such entry', { code: 'NotFound', what: 'history', id: String(target) });
    }
    return { rev };
  });

  const project = (name: string): Json => {
    status = { ...status, project: name, dirty: false };
    publishStatus();
    return {};
  };
  engine.overrides.set('project.save', () => {
    status = { ...status, dirty: false };
    publishStatus();
    return {
      save_id: 'save-1',
      rev: engine.rev,
      files_written: 3,
      files_deleted: 0,
      bytes: 2048,
      duration: { secs: 0, nanos: 0 },
    };
  });
  engine.overrides.set('project.save_as', (params) => {
    const p = requireRec(params);
    project(String(p['path']));
    return {
      save_id: 'save-2',
      rev: engine.rev,
      files_written: 3,
      files_deleted: 0,
      bytes: 2048,
      duration: { secs: 0, nanos: 0 },
    };
  });
  engine.overrides.set('project.open', (params) => project(String(requireRec(params)['path'])));
  engine.overrides.set('project.new', (params) => project(String(requireRec(params)['path'])));
  engine.overrides.set('project.recover', () => ({}));
  engine.overrides.set('project.list_recent', () => ['~/LuxGraph/Demo Show.luxproj', '~/LuxGraph/Club Night.luxproj']);

  engine.overrides.set('output.blackout', (params) => {
    status = { ...status, blackout: requireRec(params)['on'] === true };
    publishStatus();
    return {};
  });
  engine.overrides.set('output.arm', () => {
    status = { ...status, armed: true };
    publishStatus();
    return {};
  });
  engine.overrides.set('output.disarm', () => {
    status = { ...status, armed: false };
    publishStatus();
    return {};
  });
  engine.overrides.set('panic', () => {
    status = { ...status, blackout: true, armed: false };
    publishStatus();
    return {};
  });

  // Like the base handler, plus what the engine publishes to a new subscriber
  // (current status, history state, device health).
  let nextSub = 10_000;
  engine.overrides.set('sub.add', (params, conn) => {
    const session = conn.session;
    if (session === null) throw new RpcFailure(-32600, 'no session', { code: 'InvalidRequest', message: 'no session' });
    const p = requireRec(params);
    const topic = String(p['topic']);
    const id = nextSub++;
    session.subs.set(id, { topic, filter: p['filter'] });
    setTimeout(() => {
      if (topic === 'history.changed') publishHistory();
      if (topic === 'doc.patch') publishStatus();
      if (topic === 'devices') {
        engine.notifyAll('devices', {
          devices: [
            { device: 'c1', state: 'Online', reasons: [], fps: 44, rtt_ms: 2 },
            { device: 'c2', state: 'Disabled', reasons: [] },
          ],
        });
      }
    }, 0);
    return { sub: id };
  });

  return {
    engine,
    status: () => status,
    setStatus: (patch) => {
      status = { ...status, ...patch };
      publishStatus();
    },
    undoLabels: () => undo.map((e) => e.label),
  };
}
