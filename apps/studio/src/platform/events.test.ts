import { describe, expect, it } from 'vitest';

import buildRs from '../../src-tauri/build.rs?raw';
import capabilityJson from '../../src-tauri/capabilities/main.json?raw';
import eventsRs from '../../src-tauri/src/events.rs?raw';
import { DESKTOP_COMMANDS, DESKTOP_EVENTS } from './events';

describe('desktop IPC names', () => {
  it('match the Rust shell’s event names', () => {
    for (const name of Object.values(DESKTOP_EVENTS)) expect(eventsRs).toContain(`"${name}"`);
  });

  it('every command is declared in build.rs and granted to the main window only once', () => {
    const capability = JSON.parse(capabilityJson) as { permissions: string[]; windows: string[] };
    expect(capability.windows).toEqual(['main']);
    for (const cmd of DESKTOP_COMMANDS) {
      expect(buildRs).toContain(`"${cmd}"`);
      expect(capability.permissions).toContain(`allow-${cmd.replaceAll('_', '-')}`);
    }
    // Nothing else of the app is granted (the smoke command is added at run time in smoke builds only).
    const granted = capability.permissions.filter((p) => p.startsWith('allow-'));
    expect(granted).toHaveLength(DESKTOP_COMMANDS.length);
    expect(capability.permissions).not.toContain('allow-smoke-report');
  });
});
