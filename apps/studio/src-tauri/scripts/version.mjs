#!/usr/bin/env node
// The release version of LuxGraph Studio and where it is written down (docs/dev/PACKAGING.md
// "Versions"). The single source of truth is `[workspace.package] version` in
// apps/studio/src-tauri/Cargo.toml: tauri.conf.json carries no `version`, so the Tauri CLI
// takes the shell crate's version for the bundles (file names, Info.plist, the .deb/.rpm
// metadata, the Windows installers). The other places that state a version must agree with
// it, and this script checks (or rewrites) them together:
//
//   apps/studio/src-tauri/Cargo.toml   [workspace.package] version   (lux-studio, lux-sidecar)
//   Cargo.toml                         [workspace.package] version   (lux-engine --version)
//   apps/studio/package.json           "version"
//   Cargo.lock, apps/studio/src-tauri/Cargo.lock   the workspace members' entries (--locked)
//
//   node scripts/version.mjs                       print the version (after checking)
//   node scripts/version.mjs check [--tag vX.Y.Z]  check; with --tag also that the tag matches
//   node scripts/version.mjs set X.Y.Z             rewrite every place to X.Y.Z
//
// Versions are `X.Y.Z` or `X.Y.Z-N` with a numeric pre-release N (0-65535): the Windows MSI
// accepts nothing else. Owner: desktop agent.

import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const studioDir = resolve(tauriDir, '..');
const repo = resolve(studioDir, '..', '..');

export const VERSION_RE = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-(0|[1-9]\d{0,4}))?$/;

const FILES = {
  shellManifest: join(tauriDir, 'Cargo.toml'),
  engineManifest: join(repo, 'Cargo.toml'),
  packageJson: join(studioDir, 'package.json'),
  engineLock: join(repo, 'Cargo.lock'),
  shellLock: join(tauriDir, 'Cargo.lock'),
  tauriConf: join(tauriDir, 'tauri.conf.json'),
};

/**
 * @param {string} path
 * @returns {unknown}
 */
const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));

/** @param {string} p */
const rel = (p) => relative(repo, p).replaceAll('\\', '/');

/**
 * Validates a version string (see the header).
 * @param {string} v
 * @returns {string | null} the problem, or null
 */
export function versionProblem(v) {
  if (!VERSION_RE.test(v)) return `${v} is not X.Y.Z or X.Y.Z-N (numeric N, as the Windows MSI requires)`;
  const pre = v.split('-')[1];
  if (pre !== undefined && Number(pre) > 65535) return `${v}: the pre-release number must be at most 65535 (MSI)`;
  return null;
}

/** The `version = "…"` line of the `[workspace.package]` table. */
const WS_VERSION_RE = /(\[workspace\.package\][^[]*?\nversion\s*=\s*")([^"]*)(")/;

/** @param {string} path */
function manifestVersion(path) {
  const m = WS_VERSION_RE.exec(readFileSync(path, 'utf8'));
  if (m === null) throw new Error(`${rel(path)}: no [workspace.package] version`);
  return m[2] ?? '';
}

/**
 * The lockfile's path packages (no `source`: the workspace members) and their versions.
 * @param {string} path
 * @returns {Map<string, string>}
 */
function lockMembers(path) {
  /** @type {Map<string, string>} */
  const out = new Map();
  for (const block of readFileSync(path, 'utf8')
    .split(/^\[\[package\]\]$/m)
    .slice(1)) {
    if (/^source\s*=/m.test(block)) continue;
    const name = /^name\s*=\s*"([^"]*)"/m.exec(block)?.[1];
    const version = /^version\s*=\s*"([^"]*)"/m.exec(block)?.[1];
    if (name !== undefined && version !== undefined) out.set(name, version);
  }
  return out;
}

/**
 * Every stated version and the problems found.
 * @returns {{ version: string; problems: string[] }}
 */
export function inspect() {
  const version = manifestVersion(FILES.shellManifest);
  /** @type {string[]} */
  const problems = [];
  const bad = versionProblem(version);
  if (bad !== null) problems.push(`${rel(FILES.shellManifest)}: ${bad}`);
  /** @param {string} where @param {string} v */
  const want = (where, v) => {
    if (v !== version) problems.push(`${where} is ${v}, expected ${version} (${rel(FILES.shellManifest)})`);
  };
  want(`${rel(FILES.engineManifest)} [workspace.package] version`, manifestVersion(FILES.engineManifest));
  const pkg = /** @type {{ version?: string }} */ (readJson(FILES.packageJson));
  want(`${rel(FILES.packageJson)} "version"`, pkg.version ?? '(none)');
  for (const lock of [FILES.engineLock, FILES.shellLock]) {
    const members = lockMembers(lock);
    if (members.size === 0) problems.push(`${rel(lock)}: no workspace members found`);
    for (const [name, v] of members) want(`${rel(lock)} ${name}`, v);
  }
  const conf = /** @type {{ version?: unknown }} */ (readJson(FILES.tauriConf));
  if (conf.version !== undefined) {
    problems.push(`${rel(FILES.tauriConf)} must not set "version" (the bundles take ${rel(FILES.shellManifest)}'s)`);
  }
  return { version, problems };
}

/** @param {string} next */
function setVersion(next) {
  const bad = versionProblem(next);
  if (bad !== null) throw new Error(bad);
  for (const path of [FILES.shellManifest, FILES.engineManifest]) {
    const text = readFileSync(path, 'utf8');
    if (!WS_VERSION_RE.test(text)) throw new Error(`${rel(path)}: no [workspace.package] version`);
    writeFileSync(path, text.replace(WS_VERSION_RE, `$1${next}$3`));
  }
  const pkgText = readFileSync(FILES.packageJson, 'utf8');
  const pkgNext = pkgText.replace(/^(\s*"version"\s*:\s*")[^"]*(")/m, `$1${next}$2`);
  if (pkgNext === pkgText && !pkgText.includes(`"version": "${next}"`)) {
    throw new Error(`${rel(FILES.packageJson)}: no "version"`);
  }
  writeFileSync(FILES.packageJson, pkgNext);
  for (const lock of [FILES.engineLock, FILES.shellLock]) {
    const parts = readFileSync(lock, 'utf8').split(/^(?=\[\[package\]\]$)/m);
    const out = parts.map((block) =>
      block.startsWith('[[package]]') && !/^source\s*=/m.test(block)
        ? block.replace(/^(version\s*=\s*")[^"]*(")/m, `$1${next}$2`)
        : block,
    );
    writeFileSync(lock, out.join(''));
  }
}

function main() {
  const [cmd = 'print', ...rest] = process.argv.slice(2);
  if (cmd === 'set') {
    const next = rest[0];
    if (next === undefined) throw new Error('usage: version.mjs set X.Y.Z');
    setVersion(next.replace(/^v/, ''));
  } else if (cmd !== 'check' && cmd !== 'print') {
    throw new Error(`unknown command ${cmd} (print | check [--tag vX.Y.Z] | set X.Y.Z)`);
  }
  const { version, problems } = inspect();
  const tagIdx = rest.indexOf('--tag');
  if (tagIdx >= 0) {
    const tag = rest[tagIdx + 1] ?? '';
    if (tag !== `v${version}`) problems.push(`tag ${tag || '(none)'} does not match the version: expected v${version}`);
  }
  if (problems.length > 0) {
    for (const p of problems) process.stderr.write(`version: ${p}\n`);
    process.exit(1);
  }
  process.stdout.write(`${version}\n`);
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
