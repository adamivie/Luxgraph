/**
 * Test patterns and identify (07 R10, 09 C.5): request builders and
 * stop-all. Every pattern runs at the level the person set, 100 % by default;
 * there is no limiter. Full white is a power test and carries a confirm token
 * (the menu sends it only after a hold).
 *
 * Owner: patch agent.
 */

import { type ActiveOverlay, type TestPattern } from '@/gen/proto';
import { type ShellServices } from '@/shell';

import { engineRequest } from './outputContext';
import { type TestTarget } from './outputStore';

export type PatternKind = TestPattern['kind'];

export const PATTERNS: readonly { readonly kind: PatternKind; readonly label: string }[] = [
  { kind: 'solid_r', label: 'Red' },
  { kind: 'solid_g', label: 'Green' },
  { kind: 'solid_b', label: 'Blue' },
  { kind: 'solid_w', label: 'White channel' },
  { kind: 'color_order', label: 'Colour order (R G B W)' },
  { kind: 'chase', label: 'Chase' },
  { kind: 'gradient_ramp', label: 'Gradient ramp' },
  { kind: 'count', label: 'Count (10s green, 100s red)' },
];

/** The confirm token sent with full white once the hold completed. */
export const FULL_WHITE_CONFIRM = 'hold-confirmed';

/** `output.test_pattern` scope params of a target (`target` and `controller` never together). */
export function targetParams(t: TestTarget): Record<string, unknown> {
  switch (t.k) {
    case 'all':
      return {};
    case 'controller':
      return { controller: t.id };
    case 'port':
      return { controller: t.controller, port: t.port };
    case 'prop':
      return { target: { prop: t.id } };
  }
}

export function patternOf(kind: PatternKind, speedHz: number | null): TestPattern {
  switch (kind) {
    case 'chase':
      return { kind, speed_hz: speedHz };
    case 'single_node':
      return { kind, k: 0 };
    default:
      return { kind };
  }
}

/** The full `output.test_pattern` params to start a pattern. */
export function testPatternParams(
  target: TestTarget,
  pattern: TestPattern,
  level: number,
): Record<string, unknown> {
  return {
    ...targetParams(target),
    pattern,
    on: true,
    level,
    ...(pattern.kind === 'full_white' ? { confirm: FULL_WHITE_CONFIRM } : {}),
  };
}

export async function startTest(
  services: ShellServices,
  target: TestTarget,
  pattern: TestPattern,
  level: number,
): Promise<boolean> {
  const r = await engineRequest<unknown>(
    services,
    'output.test_pattern',
    testPatternParams(target, pattern, level),
    'Test pattern',
  );
  return r !== null;
}

/** Stops every test pattern and identify (Esc in Output; Show mode calls it on entry). */
export async function stopAllTests(services: ShellServices): Promise<void> {
  await Promise.all([
    engineRequest(services, 'output.test_pattern', { on: false }, 'Stop tests', { quiet: true }),
    engineRequest(services, 'output.identify', { on: false }, 'Stop identify', { quiet: true }),
  ]);
}

/** Stops one overlay. */
export async function stopOverlay(services: ShellServices, o: ActiveOverlay): Promise<void> {
  if (o.kind === 'identify')
    await engineRequest(
      services,
      'output.identify',
      { controller: o.controller ?? null, ...(o.port === null || o.port === undefined ? {} : { port: o.port }), on: false },
      'Stop identify',
    );
  else if (o.kind === 'identify_prop' && o.prop !== null && o.prop !== undefined)
    await engineRequest(services, 'output.identify', { target: { prop: o.prop }, on: false }, 'Stop identify');
  else if (o.kind === 'wire_byte' && o.controller !== null && o.controller !== undefined)
    await engineRequest(
      services,
      'output.wire_byte',
      { controller: o.controller, port: o.port ?? 0, byte: 0, on: false },
      'Stop colour order test',
    );
  else await engineRequest(services, 'output.test_pattern', { on: false }, 'Stop test pattern');
}

const PATTERN_NAMES: Readonly<Record<PatternKind, string>> = {
  solid_r: 'red',
  solid_g: 'green',
  solid_b: 'blue',
  solid_w: 'white channel',
  color_order: 'colour order',
  chase: 'chase',
  single_node: 'walk',
  gradient_ramp: 'gradient ramp',
  count: 'count',
  full_white: 'full white',
};

/** Plain text of an active overlay ("Test: chase on Falcon port 2"). */
export function overlayText(
  o: ActiveOverlay,
  names: { readonly controller: (id: string) => string; readonly prop: (id: string) => string },
): string {
  const where =
    o.prop !== null && o.prop !== undefined
      ? names.prop(o.prop)
      : o.controller !== null && o.controller !== undefined
        ? `${names.controller(o.controller)}${o.port === null || o.port === undefined ? '' : ` port ${String(o.port + 1)}`}`
        : 'all outputs';
  switch (o.kind) {
    case 'identify':
    case 'identify_prop':
      return `Identify: ${where}`;
    case 'wire_byte':
      return `Colour order test: ${where}`;
    default:
      return `Test ${o.pattern === null || o.pattern === undefined ? 'pattern' : PATTERN_NAMES[o.pattern.kind]}: ${where}`;
  }
}
