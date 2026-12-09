import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

import { inspect, versionProblem } from '../../src-tauri/scripts/version.mjs';

/**
 * Desktop packaging invariants (docs/dev/PACKAGING.md), checked in the ordinary `studio` CI job
 * so drift shows up before the bundle workflow (.github/workflows/release.yml) runs:
 * one version for every bundle, and the release workflow on the pinned toolchain.
 */
const read = (rel: string): string => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');

describe('desktop packaging', () => {
  it('states one version everywhere (scripts/version.mjs check)', () => {
    const { version, problems } = inspect();
    expect(problems).toEqual([]);
    expect(versionProblem(version)).toBeNull();
  });

  it('accepts only versions the Windows MSI can carry', () => {
    expect(versionProblem('1.2.3')).toBeNull();
    expect(versionProblem('1.2.3-4')).toBeNull();
    expect(versionProblem('1.2.3-65535')).toBeNull();
    expect(versionProblem('1.2.3-65536')).not.toBeNull();
    expect(versionProblem('1.2.3-rc.1')).not.toBeNull();
    expect(versionProblem('1.2')).not.toBeNull();
    expect(versionProblem('01.2.3')).not.toBeNull();
  });

  it('builds the bundles with the pinned Rust toolchain', () => {
    const pinned = /channel\s*=\s*"([^"]+)"/.exec(read('../../../../rust-toolchain.toml'))?.[1];
    expect(pinned).toMatch(/^\d+\.\d+\.\d+$/);
    const workflow = read('../../../../.github/workflows/release.yml');
    const pins = [...workflow.matchAll(/dtolnay\/rust-toolchain@(\S+)/g)].map((m) => m[1]);
    expect(pins.length).toBeGreaterThan(0);
    for (const pin of pins) expect(pin).toBe(pinned);
  });

  it('bundles the engine sidecar the shell looks for next to itself', () => {
    const conf = JSON.parse(read('../../src-tauri/tauri.conf.json')) as {
      bundle: { active: boolean; externalBin: string[] };
    };
    expect(conf.bundle.active).toBe(true);
    // sidecar/src/process.rs `bundled_engine`: `lux-engine[.exe]` in the shell's directory,
    // which is where the bundler installs `binaries/lux-engine-<triple>` on every OS.
    expect(conf.bundle.externalBin).toEqual(['binaries/lux-engine']);
  });
});
