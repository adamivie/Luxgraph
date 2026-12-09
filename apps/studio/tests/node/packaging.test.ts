import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

import { decodeMsiLog, msiExpectedInstallDir, msiInstallDir } from '../../src-tauri/scripts/msi.mjs';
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

  it('requires the launch check to quit the installed app on every OS', () => {
    const workflow = read('../../../../.github/workflows/release.yml');
    const step = /- name: Install and launch-check the bundles[\s\S]*?bundle-check\.mjs/.exec(workflow)?.[0] ?? '';
    expect(step).toMatch(/args=\(--target "\$\{\{ matrix\.target \}\}" --install --require-quit\)/);
    expect(step).not.toMatch(/RUNNER_OS/);
  });

  it("finds the MSI's install directory in its verbose log", () => {
    const log = [
      "MSI (c) (AC:10) [01:02:03:004]: PROPERTY CHANGE: Adding INSTALLDIR property. Its value is 'X:\\early\\'.",
      'Property(C): INSTALLDIR = C:\\Users\\me\\AppData\\Local\\Temp\\old\\',
      'Property(S): INSTALLDIR = C:\\Program Files\\LuxGraph Studio\\',
      'Property(S): INSTALLDIR_X = nope',
      'MSI (s) (2C:44) [01:02:04:005]: Product: LuxGraph Studio -- Installation completed successfully.',
    ].join('\r\n');
    expect(msiInstallDir(log)).toBe('C:\\Program Files\\LuxGraph Studio\\');
    expect(msiInstallDir('Property(C): INSTALLDIR = C:\\x\\')).toBeUndefined();
    // msiexec writes UTF-16LE with a BOM; older logs are ANSI.
    const utf16 = Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(log, 'utf16le')]);
    expect(msiInstallDir(decodeMsiLog(utf16))).toBe('C:\\Program Files\\LuxGraph Studio\\');
    expect(msiInstallDir(decodeMsiLog(Buffer.from(log, 'latin1')))).toBe('C:\\Program Files\\LuxGraph Studio\\');
  });

  it('expects the MSI where the Tauri WiX template installs', () => {
    const base = { programFiles: 'C:\\Program Files', product: 'LuxGraph Studio' };
    expect(msiExpectedInstallDir(base)).toBe('C:\\Program Files\\LuxGraph Studio');
    // A previous NSIS install's location (its default value) is reused...
    expect(msiExpectedInstallDir({ ...base, nsisDefault: 'D:\\Apps\\Lux' })).toBe('D:\\Apps\\Lux');
    // ...unless a previous MSI recorded its own InstallDir.
    expect(msiExpectedInstallDir({ ...base, nsisDefault: 'D:\\Apps\\Lux', installDir: 'E:\\Lux\\' })).toBe('E:\\Lux\\');
  });
});
