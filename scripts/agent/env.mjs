// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
// Shared process environment for the headless agent runner: puts the per-user tool folders on PATH so the
// pinned agent CLIs and cargo resolve the same way from any shell (see agents/skills/spiral-orchestrate).
import { existsSync } from 'node:fs';
import { homedir, platform } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = resolve(fileURLToPath(new URL('../..', import.meta.url)));
export const IS_WIN = platform() === 'win32';

export function toolEnv(extra = {}) {
  const env = { ...process.env };
  const pathKey = Object.keys(env).find((k) => k.toLowerCase() === 'path') ?? 'PATH';
  const dirs = [
    join(homedir(), '.opencode', 'bin'), // the opencode CLI lives here on the owner Mac
    join(homedir(), '.cargo', 'bin'),
    join(homedir(), '.local', 'bin'),
    join(homedir(), '.npm-global'), // agent CLIs on Windows (npm -g --prefix ~/.npm-global)
    join(homedir(), '.npm-global', 'bin'), // same on Linux and macOS
  ].filter(existsSync);
  // /usr/bin first: agent bin/ folders on the owner Mac can shadow git with a broken shim (see scripts/doctor.sh).
  env[pathKey] = ['/usr/bin', '/bin', ...dirs, env[pathKey], ...gitUsrBin(env[pathKey])].join(delimiter);
  return { ...env, ...extra };
}

/**
 * Git for Windows' POSIX tools (sh, grep), which the script tests call. A PowerShell-launched agent has only
 * git's cmd folder on PATH. Appended, not prepended, so Git's find and sort never shadow the Windows ones.
 */
export function gitUsrBin(path, isWin = IS_WIN, programFiles = process.env.ProgramFiles) {
  if (!isWin || !programFiles) return [];
  const dir = join(programFiles, 'Git', 'usr', 'bin');
  const has = String(path ?? '')
    .split(delimiter)
    .some((p) => p.toLowerCase() === dir.toLowerCase());
  return has || !existsSync(dir) ? [] : [dir];
}

/** True when the module at `metaUrl` is the script node was started with. */
export function isMain(metaUrl) {
  return Boolean(process.argv[1]) && resolve(process.argv[1]) === fileURLToPath(metaUrl);
}
