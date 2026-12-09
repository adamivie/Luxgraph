#!/usr/bin/env node
// Checks the bundles `tauri build` produced (docs/dev/PACKAGING.md "Verification"): for each
// package format it reads the package metadata, installs or extracts it the way a user's
// machine would, checks the installed layout (the app, the lux-engine sidecar next to it,
// the version, the architectures / signature / C runtime where the OS cares) and then runs
// the package launch check (`smoke.mjs --package`) against the INSTALLED app and its bundled
// sidecar. Finally it uninstalls what it installed.
//
//   node scripts/bundle-check.mjs [--target <triple>] [--bundle-dir <dir>] [--install]
//                                 [--require-quit] [--expect-signed] [--expect-notarized]
//                                 [--no-smoke]
//                                 [format ...]
//
// Formats (default: every format of this OS): Linux `deb rpm appimage`, macOS `app dmg`,
// Windows `nsis msi`. Each must be present exactly once in the bundle directory
// (`<CARGO_TARGET_DIR or target>/[<triple>/]release/bundle`) with the current version
// (scripts/version.mjs).
//
//   deb       metadata (version, Depends on WebKitGTK 4.1, files); `--install`: `apt-get
//             install ./…deb` (dependencies resolved from the archive; sudo when not root),
//             checked from /usr/bin, then `apt-get remove`; else `dpkg-deb -x`.
//   rpm       digests (`rpm -K`), metadata (`rpm -qp`: version, files, the WebKitGTK 4.1
//             library requirement); unpacked with rpm2archive or rpm2cpio (no rpm-based OS
//             needed).
//   appimage  `--appimage-extract`, run through its AppRun (the AppImage's own environment).
//   app       the .app the dmg wraps: Info.plist version, `codesign --verify --deep --strict`,
//             lipo architectures of the shell and the sidecar (both slices when universal).
//   dmg       `hdiutil attach`, the .app and the /Applications link in it, the .app copied out
//             (as a user drags it) and checked like `app`, then launched from there.
//             `--expect-notarized`: also Gatekeeper (`spctl`) and the stapled ticket.
//   nsis      silent per-user install (`/S /D=<dir>`), checked there, silent uninstall (the
//             files must go). The uninstaller keeps the install location in the registry
//             (below); when it was not there before, it is removed again.
//   msi       `--install`: `msiexec /i /qn` (per machine) then `msiexec /x`; else an
//             administrative image (`msiexec /a`), which unpacks the same files. The install
//             directory is read from the install log (`INSTALLDIR`) and must be where the
//             Tauri WiX template puts it: `%ProgramFiles%\<productName>` (ProgramFiles64Folder),
//             unless HKCU\Software\<publisher>\<productName> holds a previous install's
//             location (its `InstallDir`, else the NSIS installer's default value), which the
//             template reuses. The registry's `InstallDir` must name it after the install and
//             be gone after the uninstall. The log's tail is printed when either step fails.
//
// `--expect-signed`: macOS, the .app is signed with a Developer ID (else an ad-hoc signature
// is enough); Windows, the installers and both installed executables carry a valid
// Authenticode signature.
//
// On Windows both executables must not import the Visual C++ runtime DLLs (vcruntime*,
// msvcp*): a user's machine need not have the Redistributable (stage-engine.mjs builds the
// engine with the static CRT; tauri-build does the same for the shell).
// Owner: desktop agent.

import { execFileSync, spawnSync } from 'node:child_process';
import {
  accessSync,
  constants,
  copyFileSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { decodeMsiLog, msiExpectedInstallDir, msiInstallDir } from './msi.mjs';
import { inspect } from './version.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const repo = resolve(tauriDir, '..', '..', '..');

const ALL = {
  linux: ['deb', 'rpm', 'appimage'],
  darwin: ['app', 'dmg'],
  win32: ['nsis', 'msi'],
};

// ---- arguments ------------------------------------------------------------------------------

const FLAGS = ['--install', '--require-quit', '--expect-signed', '--expect-notarized', '--no-smoke'];
const OPTIONS = ['--target', '--bundle-dir'];
/** @type {Map<string, string>} */
const options = new Map();
/** @type {string[]} */
const formats = [];
{
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i] ?? '';
    if (OPTIONS.includes(a)) {
      const v = argv[++i];
      if (v === undefined || v.startsWith('--')) throw new Error(`${a} needs a value`);
      options.set(a, v);
    } else if (a.startsWith('--')) {
      if (!FLAGS.includes(a)) throw new Error(`unknown flag ${a} (${[...FLAGS, ...OPTIONS].join(', ')})`);
    } else {
      formats.push(a);
    }
  }
}
const install = process.argv.includes('--install');
const requireQuit = process.argv.includes('--require-quit');
const expectNotarized = process.argv.includes('--expect-notarized');
const expectSigned = expectNotarized || process.argv.includes('--expect-signed');
const noSmoke = process.argv.includes('--no-smoke');
const target = options.get('--target');

if (!['linux', 'darwin', 'win32'].includes(process.platform)) throw new Error(`no bundles on ${process.platform}`);
const platform = /** @type {'linux' | 'darwin' | 'win32'} */ (process.platform);
const osFormats = ALL[platform];
for (const f of formats) {
  if (!osFormats.includes(f)) throw new Error(`format ${f} is not built on ${platform} (${osFormats.join(', ')})`);
}
const wanted = formats.length > 0 ? formats : osFormats;

const targetDir = process.env['CARGO_TARGET_DIR'] ?? join(repo, 'target');
const bundleDir = resolve(
  options.get('--bundle-dir') ?? join(targetDir, ...(target ? [target] : []), 'release', 'bundle'),
);

/** @type {unknown} */
const confRaw = JSON.parse(readFileSync(join(tauriDir, 'tauri.conf.json'), 'utf8'));
const conf =
  /** @type {{ productName: string; mainBinaryName: string; identifier: string; bundle?: { publisher?: string } }} */ (
    confRaw
  );
const product = conf.productName;
/** The Windows installers' manufacturer: `bundle.publisher`, else the identifier's second part (tauri-bundler). */
const publisher = conf.bundle?.publisher ?? conf.identifier.split('.')[1] ?? product;
const exe = platform === 'win32' ? '.exe' : '';
const appBin = `${conf.mainBinaryName}${exe}`;
const engineBin = `lux-engine${exe}`;

const { version, problems } = inspect();
if (problems.length > 0) throw new Error(`version: ${problems.join('; ')}`);
/** X.Y.Z without a pre-release (what Info.plist and some package names carry). */
const coreVersion = version.split('-')[0] ?? version;

// ---- helpers --------------------------------------------------------------------------------

/**
 * Runs a command (inherited output) and fails on a non-zero exit.
 * @param {string} cmd
 * @param {string[]} args
 * @param {{ cwd?: string; ok?: number[] }} [opts]
 */
function run(cmd, args, opts = {}) {
  process.stdout.write(`$ ${cmd} ${args.join(' ')}\n`);
  const r = spawnSync(cmd, args, { stdio: 'inherit', cwd: opts.cwd });
  if (r.error !== undefined) throw new Error(`${cmd}: ${r.error.message}`);
  const ok = opts.ok ?? [0];
  if (r.status === null || !ok.includes(r.status)) {
    throw new Error(`${cmd} ${args.join(' ')} exited with ${String(r.status ?? r.signal)}`);
  }
}

/**
 * Runs a command and returns its stdout.
 * @param {string} cmd
 * @param {string[]} args
 */
const out = (cmd, args) => execFileSync(cmd, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });

/** Root, or `sudo` in front. */
const asRoot = (/** @type {string} */ cmd, /** @type {string[]} */ args) => {
  if (process.getuid?.() === 0) run(cmd, args);
  else run('sudo', ['-n', cmd, ...args]);
};

/** @param {string} cmd */
function have(cmd) {
  const r = spawnSync(platform === 'win32' ? 'where' : 'which', [cmd], { stdio: 'ignore' });
  return r.status === 0;
}

/**
 * The one file in `dir` with `ext` for this version (`.app` bundles are directories).
 * @param {string} dir
 * @param {string} ext
 */
function artifact(dir, ext) {
  const full = join(bundleDir, dir);
  if (!existsSync(full)) throw new Error(`no ${full} (was this format built?)`);
  const all = readdirSync(full).filter((n) => n.endsWith(ext));
  const versioned = ext === '.app' ? all : all.filter((n) => n.includes(version) || n.includes(coreVersion));
  if (versioned.length !== 1) {
    throw new Error(`expected one ${ext} for ${version} in ${full}, found: ${all.join(', ') || 'none'}`);
  }
  return join(full, versioned[0] ?? '');
}

/** @param {string} p */
function mustBeExecutable(p) {
  if (!existsSync(p)) throw new Error(`missing: ${p}`);
  if (platform !== 'win32') accessSync(p, constants.X_OK);
}

/** @param {string} what @param {boolean} cond @param {string} detail */
function check(what, cond, detail) {
  if (!cond) throw new Error(`${what}: ${detail}`);
  process.stdout.write(`  ok: ${what}\n`);
}

/**
 * DLLs a PE executable imports (import and delay-import directories).
 * @param {string} file
 * @returns {string[]}
 */
export function peImports(file) {
  const b = readFileSync(file);
  const pe = b.readUInt32LE(0x3c);
  if (b.toString('latin1', pe, pe + 4) !== 'PE\0\0') throw new Error(`${file} is not a PE file`);
  const coff = pe + 4;
  const sections = b.readUInt16LE(coff + 2);
  const optSize = b.readUInt16LE(coff + 16);
  const opt = coff + 20;
  const magic = b.readUInt16LE(opt);
  const dirs = opt + (magic === 0x20b ? 112 : 96);
  const table = opt + optSize;
  /** @param {number} rva */
  const offset = (rva) => {
    for (let i = 0; i < sections; i++) {
      const s = table + i * 40;
      const va = b.readUInt32LE(s + 12);
      const size = Math.max(b.readUInt32LE(s + 8), b.readUInt32LE(s + 16));
      if (rva >= va && rva < va + size) return rva - va + b.readUInt32LE(s + 20);
    }
    throw new Error(`${file}: RVA ${rva.toString(16)} is in no section`);
  };
  /** @param {number} rva */
  const cstr = (rva) => {
    const at = offset(rva);
    return b.toString('latin1', at, b.indexOf(0, at));
  };
  /** @type {string[]} */
  const names = [];
  const importRva = b.readUInt32LE(dirs + 8);
  if (importRva !== 0) {
    for (let d = offset(importRva); ; d += 20) {
      const name = b.readUInt32LE(d + 12);
      if (name === 0) break;
      names.push(cstr(name));
    }
  }
  const delayRva = b.readUInt32LE(dirs + 13 * 8);
  if (delayRva !== 0) {
    for (let d = offset(delayRva); ; d += 32) {
      const name = b.readUInt32LE(d + 4);
      if (name === 0) break;
      names.push(cstr(name));
    }
  }
  return names;
}

/**
 * Windows: the file carries a valid Authenticode signature.
 * @param {string} file
 */
function authenticode(file) {
  const ps = `(Get-AuthenticodeSignature -LiteralPath '${file.replaceAll("'", "''")}').Status`;
  const status = out('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps]).trim();
  check(`${basename(file)} Authenticode signature ${status}`, status === 'Valid', 'expected Valid');
}

/**
 * The installed layout: both executables, the engine's version, Windows CRT imports.
 * @param {string} app
 * @param {string} engine
 */
function checkLayout(app, engine) {
  mustBeExecutable(app);
  mustBeExecutable(engine);
  check(
    'the sidecar is next to the app',
    dirname(resolve(engine)) === dirname(resolve(app)) || app.endsWith('AppRun'),
    `${engine} vs ${app}`,
  );
  const v = out(engine, ['--version']).trim();
  check(`lux-engine --version (${v})`, v.split(/\s+/).includes(version), `expected ${version}`);
  if (platform === 'win32' && expectSigned) {
    for (const f of [app, engine]) authenticode(f);
  }
  if (platform === 'win32') {
    for (const f of [app, engine]) {
      const imports = peImports(f);
      const crt = imports.filter((n) => /^(vcruntime|msvcp)\d+/i.test(n));
      check(`${basename(f)} links the C runtime statically`, crt.length === 0, `imports ${crt.join(', ')}`);
    }
  }
}

/**
 * The package launch check against the installed app.
 * @param {string} app
 * @param {string} engine
 */
function smoke(app, engine) {
  if (noSmoke) return;
  const args = [join(here, 'smoke.mjs'), '--package', '--app', app, '--engine', engine];
  if (requireQuit) args.push('--require-quit');
  run(process.execPath, args);
}

/** @param {string} prefix */
const scratch = (prefix) => mkdtempSync(join(tmpdir(), `lux-bundle-${prefix}-`));

/**
 * macOS: checks an .app bundle (version, signature, architectures, sidecar).
 * @param {string} bundle
 */
function checkMacApp(bundle) {
  const macos = join(bundle, 'Contents', 'MacOS');
  const app = join(macos, appBin);
  const engine = join(macos, engineBin);
  const plist = join(bundle, 'Contents', 'Info.plist');
  const short = out('plutil', ['-extract', 'CFBundleShortVersionString', 'raw', plist]).trim();
  check(`Info.plist version ${short}`, short === version || short === coreVersion, `expected ${version}`);
  const exec = out('plutil', ['-extract', 'CFBundleExecutable', 'raw', plist]).trim();
  check(`CFBundleExecutable ${exec}`, exec === appBin, `expected ${appBin}`);
  // src-tauri/Info.plist is merged in (the local network prompt's reason).
  const lan = spawnSync('plutil', ['-extract', 'NSLocalNetworkUsageDescription', 'raw', plist], { encoding: 'utf8' });
  check('Info.plist explains local network access', lan.status === 0 && lan.stdout.trim() !== '', 'key missing');
  run('codesign', ['--verify', '--deep', '--strict', '--verbose=2', bundle]);
  // `codesign -d` reports on stderr.
  const sig = spawnSync('codesign', ['-dv', '--verbose=2', bundle], { encoding: 'utf8' }).stderr;
  process.stdout.write(sig);
  if (expectSigned) {
    check(
      'signed with a Developer ID',
      /^Authority=Developer ID Application/m.test(sig),
      'not signed with an identity',
    );
  } else {
    check('signed (ad hoc at least)', /^Signature=adhoc$/m.test(sig) || /^Authority=/m.test(sig), sig);
  }
  const want =
    target === 'universal-apple-darwin'
      ? ['arm64', 'x86_64']
      : [target?.startsWith('x86_64') || (!target && process.arch === 'x64') ? 'x86_64' : 'arm64'];
  for (const f of [app, engine]) {
    mustBeExecutable(f);
    const archs = out('lipo', ['-archs', f]).trim().split(/\s+/);
    check(
      `${basename(f)} architectures ${archs.join(' ')}`,
      want.every((a) => archs.includes(a)),
      `expected ${want.join(' ')}`,
    );
  }
  if (expectNotarized) {
    run('spctl', ['--assess', '--type', 'execute', '--verbose=4', bundle]);
    run('xcrun', ['stapler', 'validate', bundle]);
  }
  return { app, engine };
}

/**
 * Windows: stops processes running `file` (an app an installer may have started), so the
 * launch check starts the only instance.
 * @param {string} file
 */
function stopRunning(file) {
  const ps = `Get-Process | Where-Object { $_.Path -eq '${file.replaceAll("'", "''")}' } | Stop-Process -Force -PassThru | ForEach-Object { $_.Id }`;
  const ids = out('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps]).trim();
  if (ids !== '') process.stdout.write(`  stopped ${file} started by the installer (pid ${ids})\n`);
}

/**
 * Windows: where the Tauri installers keep the install location, HKCU\Software\<publisher>\
 * <productName> (NSIS: the default value; MSI: `InstallDir`). The MSI's INSTALLDIR starts from it.
 */
const INSTALL_KEY = `HKCU:\\Software\\${publisher}\\${product}`;

/** @param {string} script */
/**
 * Runs a PowerShell script and returns its output. Any error stops it with a non-zero exit;
 * otherwise it exits 0 explicitly (`-Command` reports a failed last statement as exit 1 even
 * when the error was expected, e.g. a lookup of a key that is not there).
 * @param {string} script
 */
const powershell = (script) =>
  out('powershell.exe', [
    '-NoProfile',
    '-NonInteractive',
    '-Command',
    `$ErrorActionPreference = 'Stop'; ${script}; exit 0`,
  ]).trim();

/** @param {string} s */
const psQuote = (s) => `'${s.replaceAll("'", "''")}'`;

/** Windows: whether the install-location key exists. */
const installKeyExists = () => powershell(`Test-Path -LiteralPath ${psQuote(INSTALL_KEY)}`) === 'True';

/**
 * Windows: a value of the install-location key ('' = its default value), or undefined.
 * @param {string} name
 */
function installKeyValue(name) {
  const v = powershell(
    `if (Test-Path -LiteralPath ${psQuote(INSTALL_KEY)}) { (Get-Item -LiteralPath ${psQuote(INSTALL_KEY)}).GetValue(${psQuote(name)}) }`,
  );
  return v === '' ? undefined : v;
}

/** Windows: removes the install-location key (and the publisher key when that is left empty). */
function removeInstallKey() {
  const parent = INSTALL_KEY.slice(0, INSTALL_KEY.lastIndexOf('\\'));
  powershell(
    `Remove-Item -LiteralPath ${psQuote(INSTALL_KEY)} -Recurse -Force; ` +
      `if (Test-Path -LiteralPath ${psQuote(parent)}) { $p = Get-Item -LiteralPath ${psQuote(parent)}; ` +
      `if ($p.SubKeyCount -eq 0 -and $p.ValueCount -eq 0) { Remove-Item -LiteralPath ${psQuote(parent)} } }`,
  );
}

/**
 * Windows: the same directory (case, separators, a trailing backslash, 8.3 short names)?
 * @param {string} a
 * @param {string} b
 */
function sameDir(a, b) {
  const norm = (/** @type {string} */ p) => {
    let full = resolve(p);
    try {
      full = realpathSync.native(full);
    } catch {
      // Not there (any more): compare as written.
    }
    return full.replace(/[\\/]+$/, '').toLowerCase();
  };
  return norm(a) === norm(b);
}

/**
 * Reads an msiexec log ('' when there is none).
 * @param {string} file
 */
const readMsiLog = (file) => (existsSync(file) ? decodeMsiLog(readFileSync(file)) : '');

/**
 * Prints the end of an msiexec log (on failure).
 * @param {string} log
 * @param {number} [lines]
 */
function printMsiLogTail(log, lines = 80) {
  const text = readMsiLog(log);
  if (text === '') {
    process.stdout.write(`  (no msiexec log at ${log})\n`);
    return;
  }
  const tail = text.split(/\r?\n/).slice(-lines).join('\n');
  process.stdout.write(`  ---- last ${String(lines)} lines of ${log}\n${tail}\n  ----\n`);
}

/** @param {number} ms */
const sleepSync = (ms) => {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
};

// ---- formats --------------------------------------------------------------------------------

/** @type {Record<string, () => void>} */
const CHECKS = {
  deb() {
    const deb = artifact('deb', '.deb');
    const field = (/** @type {string} */ f) => out('dpkg-deb', ['-f', deb, f]).trim();
    check(`deb Version ${field('Version')}`, field('Version') === version, `expected ${version}`);
    check('deb depends on WebKitGTK 4.1', field('Depends').includes('libwebkit2gtk-4.1-0'), field('Depends'));
    // `dpkg-deb -c` lines are `tar -tv` lines: mode owner size date time path.
    const files = out('dpkg-deb', ['-c', deb])
      .split('\n')
      .map((l) => l.trim().split(/\s+/).slice(5).join(' ').replace(/^\.\//, ''));
    for (const f of [`usr/bin/${appBin}`, `usr/bin/${engineBin}`, `usr/share/applications/${product}.desktop`]) {
      check(`deb contains /${f}`, files.includes(f), 'not in the package');
    }
    const pkg = field('Package');
    if (install) {
      asRoot('apt-get', ['install', '-y', '--no-install-recommends', resolve(deb)]);
      try {
        const app = `/usr/bin/${appBin}`;
        const engine = `/usr/bin/${engineBin}`;
        checkLayout(app, engine);
        smoke(app, engine);
      } finally {
        asRoot('apt-get', ['remove', '-y', pkg]);
      }
      check(
        'deb removed cleanly',
        !existsSync(`/usr/bin/${appBin}`) && !existsSync(`/usr/bin/${engineBin}`),
        'files left',
      );
    } else {
      const dir = scratch('deb');
      try {
        run('dpkg-deb', ['-x', deb, dir]);
        const app = join(dir, 'usr', 'bin', appBin);
        const engine = join(dir, 'usr', 'bin', engineBin);
        checkLayout(app, engine);
        smoke(app, engine);
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    }
  },

  rpm() {
    const rpm = artifact('rpm', '.rpm');
    if (!have('rpm')) throw new Error('rpm (apt: rpm rpm2cpio cpio) is needed to check the .rpm');
    run('rpm', ['-K', '--nosignature', rpm]);
    const q = (/** @type {string[]} */ a) => out('rpm', ['-qp', ...a, rpm]);
    const v = q(['--queryformat', '%{VERSION}']).trim();
    check(
      `rpm Version ${v}`,
      v === version || v === coreVersion || v === version.replace('-', '~'),
      `expected ${version}`,
    );
    check('rpm requires WebKitGTK 4.1', q(['--requires']).includes('libwebkit2gtk-4.1.so.0'), q(['--requires']));
    const files = q(['-l']);
    for (const f of [`/usr/bin/${appBin}`, `/usr/bin/${engineBin}`])
      check(`rpm contains ${f}`, files.split('\n').includes(f), 'not in the package');
    const dir = scratch('rpm');
    try {
      if (have('rpm2archive')) {
        // rpm2archive (librpm) turns the payload into a gzipped tarball; tar puts it in place.
        // Given a file, rpm 4.17 (Ubuntu 22.04) writes `<file>.tgz` beside it, while rpm 4.18+
        // writes the tarball to stdout whenever stdout is not a terminal: run it on a copy in
        // the scratch directory and take whichever of the two it produced.
        const copy = join(dir, 'payload.rpm');
        const tgz = `${copy}.tgz`;
        copyFileSync(rpm, copy);
        const conv = spawnSync('rpm2archive', [copy], { maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'inherit'] });
        if (conv.status !== 0) throw new Error(`rpm2archive exited with ${String(conv.status)}`);
        if (conv.stdout.length > 0) writeFileSync(tgz, conv.stdout);
        if (!existsSync(tgz))
          throw new Error('rpm2archive produced no tarball (neither on stdout nor beside the file)');
        const r = spawnSync('tar', ['-xzf', tgz], { cwd: dir, stdio: ['ignore', 'inherit', 'inherit'] });
        if (r.status !== 0) throw new Error(`tar exited with ${String(r.status)}`);
        rmSync(copy);
        rmSync(tgz);
      } else {
        // rpm2cpio exits 1 on the payloads the Tauri bundler writes (it checks a payload size
        // tag they do not carry) although the archive is complete (`rpm -K` checked the
        // digests above): judge by cpio and by the files checked below.
        if (!have('cpio')) throw new Error('rpm2archive, or rpm2cpio and cpio, are needed to unpack the .rpm');
        const payload = spawnSync('rpm2cpio', [rpm], { maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'inherit'] });
        const r = spawnSync('cpio', ['-idm', '--quiet'], {
          cwd: dir,
          input: payload.stdout,
          stdio: ['pipe', 'inherit', 'inherit'],
        });
        if (r.status !== 0) throw new Error(`cpio exited with ${String(r.status)}`);
      }
      const app = join(dir, 'usr', 'bin', appBin);
      const engine = join(dir, 'usr', 'bin', engineBin);
      checkLayout(app, engine);
      smoke(app, engine);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },

  appimage() {
    const image = artifact('appimage', '.AppImage');
    const dir = scratch('appimage');
    try {
      run(resolve(image), ['--appimage-extract'], { cwd: dir });
      const root = join(dir, 'squashfs-root');
      const app = join(root, 'AppRun');
      const engine = join(root, 'usr', 'bin', engineBin);
      mustBeExecutable(join(root, 'usr', 'bin', appBin));
      checkLayout(app, engine);
      smoke(app, engine);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },

  app() {
    checkMacApp(artifact('macos', '.app'));
  },

  dmg() {
    const dmg = artifact('dmg', '.dmg');
    const dir = scratch('dmg');
    const mnt = join(dir, 'mnt');
    try {
      run('hdiutil', ['attach', '-nobrowse', '-readonly', '-noautoopen', '-mountpoint', mnt, dmg]);
      const apps = join(dir, 'Applications');
      try {
        const inside = join(mnt, `${product}.app`);
        check(`dmg contains ${product}.app`, existsSync(inside), readdirSync(mnt).join(', '));
        check('dmg links /Applications', existsSync(join(mnt, 'Applications')), readdirSync(mnt).join(', '));
        run('ditto', [inside, join(apps, `${product}.app`)]);
      } finally {
        let detached = false;
        for (let i = 0; i < 5 && !detached; i++) {
          detached =
            spawnSync('hdiutil', ['detach', mnt, ...(i > 2 ? ['-force'] : [])], { stdio: 'inherit' }).status === 0;
          if (!detached) sleepSync(2000);
        }
      }
      const { app, engine } = checkMacApp(join(apps, `${product}.app`));
      checkLayout(app, engine);
      smoke(app, engine);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },

  nsis() {
    const setup = artifact('nsis', '-setup.exe');
    if (expectSigned) authenticode(setup);
    const dir = join(scratch('nsis'), 'LuxGraphStudio');
    const keyBefore = installKeyExists();
    try {
      // /D must come last and unquoted (the scratch path has no spaces).
      run(setup, ['/S', `/D=${dir}`]);
      const recorded = installKeyValue('');
      check(
        `NSIS recorded the install location (${INSTALL_KEY})`,
        recorded !== undefined && sameDir(recorded, dir),
        `${String(recorded)}, expected ${dir}`,
      );
      const app = join(dir, appBin);
      const engine = join(dir, engineBin);
      check('NSIS installed the app', existsSync(app), `no ${app}`);
      check('NSIS installed an uninstaller', existsSync(join(dir, 'uninstall.exe')), 'no uninstall.exe');
      sleepSync(2000);
      stopRunning(app);
      checkLayout(app, engine);
      smoke(app, engine);
      // The uninstaller copies itself to %TEMP% and returns at once: wait for the files to go.
      run(join(dir, 'uninstall.exe'), ['/S']);
      const deadline = Date.now() + 60_000;
      while ((existsSync(app) || existsSync(engine)) && Date.now() < deadline) sleepSync(500);
      check('NSIS uninstalled the app', !existsSync(app) && !existsSync(engine), `files left in ${dir}`);
    } finally {
      rmSync(dirname(dir), { recursive: true, force: true });
      // A silent uninstall keeps the location (Tauri's NSIS template removes it only with
      // "delete app data"), and the MSI would install into that deleted directory: restore
      // the machine's state when this check created the key.
      if (!keyBefore && installKeyExists()) {
        process.stdout.write(`  the uninstall kept ${INSTALL_KEY}; removing it (it did not exist before)\n`);
        removeInstallKey();
      }
    }
  },

  msi() {
    const msi = artifact('msi', '.msi');
    if (expectSigned) authenticode(msi);
    const work = scratch('msi');
    try {
      if (install) {
        const log = join(work, 'install.log');
        const uninstallLog = join(work, 'uninstall.log');
        // Where the WiX template installs (see the header): a previous install's location from
        // HKCU (InstallDir wins over the NSIS default value), else Program Files.
        const keyBefore = installKeyExists();
        const installDirBefore = installKeyValue('InstallDir');
        const nsisDefault = installKeyValue('');
        const previous = installDirBefore ?? nsisDefault;
        const expected = msiExpectedInstallDir({
          installDir: installDirBefore,
          nsisDefault,
          programFiles: process.env['ProgramW6432'] ?? process.env['ProgramFiles'] ?? 'C:\\Program Files',
          product,
        });
        process.stdout.write(
          `  expected install directory: ${expected}${previous === undefined ? '' : ` (previous install, ${INSTALL_KEY})`}\n`,
        );
        /** @type {string | undefined} */
        let dir;
        /** @type {Error | undefined} */
        let failure;
        try {
          // spawnSync waits for msiexec itself (CreateProcess + wait: a GUI-subsystem program
          // returns at once only when started through cmd.exe without `start /wait`), so the
          // exit code is the install's result; 3010 = success, restart required.
          run('msiexec', ['/i', msi, '/qn', '/norestart', '/l*v', log], { ok: [0, 3010] });
          dir = msiInstallDir(readMsiLog(log));
          check(`MSI install log names INSTALLDIR (${String(dir)})`, dir !== undefined, `no INSTALLDIR in ${log}`);
          const installed = /** @type {string} */ (dir);
          check(`MSI installed into ${expected}`, sameDir(installed, expected), `INSTALLDIR is ${installed}`);
          const recorded = installKeyValue('InstallDir');
          check(
            `MSI recorded the install location (${INSTALL_KEY} InstallDir)`,
            recorded !== undefined && sameDir(recorded, installed),
            String(recorded),
          );
          const app = join(installed, appBin);
          check('MSI installed the app', existsSync(app), `no ${app}`);
          stopRunning(app);
          checkLayout(app, join(installed, engineBin));
          smoke(app, join(installed, engineBin));
        } catch (err) {
          printMsiLogTail(log);
          failure = err instanceof Error ? err : new Error(String(err));
        }
        // Uninstall whatever happened; the first failure is the one reported.
        try {
          run('msiexec', ['/x', msi, '/qn', '/norestart', '/l*v', uninstallLog], { ok: [0, 3010] });
        } catch (err) {
          printMsiLogTail(uninstallLog);
          const e = err instanceof Error ? err : new Error(String(err));
          if (failure === undefined) failure = e;
          else process.stdout.write(`  uninstall failed too: ${e.message}\n`);
        }
        if (failure !== undefined) throw failure;
        const installed = /** @type {string} */ (dir);
        const left = [appBin, engineBin].filter((f) => existsSync(join(installed, f)));
        if (left.length > 0) printMsiLogTail(uninstallLog);
        check('MSI uninstalled the app', left.length === 0, `${left.join(', ')} left in ${installed}`);
        const recordedAfter = installKeyValue('InstallDir');
        check(
          'MSI removed its InstallDir value',
          recordedAfter === undefined || recordedAfter === installDirBefore,
          `${INSTALL_KEY} InstallDir is still ${recordedAfter}`,
        );
        if (!keyBefore && installKeyExists()) removeInstallKey();
      } else {
        const image = join(work, 'image');
        run('msiexec', ['/a', msi, '/qn', `TARGETDIR=${image}`, '/l*v', join(work, 'admin.log')]);
        /** @param {string} d @returns {string | undefined} */
        const find = (d) => {
          for (const e of readdirSync(d, { withFileTypes: true })) {
            const p = join(d, e.name);
            if (e.isFile() && e.name.toLowerCase() === appBin.toLowerCase()) return p;
            if (e.isDirectory()) {
              const f = find(p);
              if (f !== undefined) return f;
            }
          }
          return undefined;
        };
        const app = find(image);
        if (app === undefined) throw new Error(`no ${appBin} in the MSI's administrative image`);
        checkLayout(app, join(dirname(app), engineBin));
        smoke(app, join(dirname(app), engineBin));
      }
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  },
};

let failed = 0;
process.stdout.write(`bundle-check: ${product} ${version} in ${bundleDir}: ${wanted.join(', ')}\n`);
for (const f of wanted) {
  process.stdout.write(`\n== ${f}\n`);
  try {
    const check = CHECKS[f];
    if (check === undefined) throw new Error(`no check for ${f}`);
    check();
    process.stdout.write(`== ${f}: PASS\n`);
  } catch (err) {
    failed++;
    process.stdout.write(`== ${f}: FAIL: ${err instanceof Error ? err.message : String(err)}\n`);
  }
}
process.stdout.write(`\nbundle-check: ${String(wanted.length - failed)}/${String(wanted.length)} formats passed\n`);
process.exit(failed === 0 ? 0 : 1);
