// Windows MSI helpers for bundle-check.mjs (docs/dev/PACKAGING.md "Verification"), kept free of
// side effects so tests/node/packaging.test.ts can check them on any OS. Owner: desktop agent.

import { win32 } from 'node:path';

/**
 * Decodes an msiexec log: `/l*v` writes UTF-16LE with a byte-order mark, or ANSI text.
 * @param {Buffer} bytes
 * @returns {string}
 */
export function decodeMsiLog(bytes) {
  if (bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0xfe) return bytes.toString('utf16le', 2);
  return bytes.toString('latin1');
}

/**
 * The INSTALLDIR an install used: the last `Property(S): INSTALLDIR = …` line of its verbose log
 * (the server-side property dump at the end of the install), or undefined.
 * @param {string} log
 * @returns {string | undefined}
 */
export function msiInstallDir(log) {
  const all = [...log.matchAll(/^Property\(S\): INSTALLDIR = (.*?)\r?$/gm)];
  const dir = all.at(-1)?.[1]?.trim();
  return dir === '' ? undefined : dir;
}

/**
 * Where the Tauri WiX template (tauri-bundler `msi/main.wxs`) installs: INSTALLDIR is
 * `[ProgramFiles64Folder]<productName>` (per machine), unless HKCU\Software\<publisher>\
 * <productName> holds a previous install's location. The template searches that key's default
 * value (what the NSIS installer writes) and then its `InstallDir` value (what the MSI writes);
 * the last search that finds something wins.
 * @param {{ installDir?: string | undefined; nsisDefault?: string | undefined; programFiles: string; product: string }} where
 * @returns {string}
 */
export function msiExpectedInstallDir({ installDir, nsisDefault, programFiles, product }) {
  return installDir ?? nsisDefault ?? win32.join(programFiles, product);
}
