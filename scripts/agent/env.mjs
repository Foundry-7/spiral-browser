// Provenance (ADR-0009): copied from Miton (owner grant — docs/decisions/0009-miton-salvage.md), adapted for Spiral.
// Shared process environment for the headless agent runner: puts the per-user tool folders on PATH so the
// pinned agent CLIs and cargo resolve the same way from any shell (see agents/skills/spiral-orchestrate).
import { existsSync, readFileSync } from 'node:fs';
import { homedir, platform } from 'node:os';
import { delimiter, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = resolve(fileURLToPath(new URL('../..', import.meta.url)));
export const IS_WIN = platform() === 'win32';

export function toolEnv(extra = {}) {
  const env = { ...process.env };
  const pathKey = Object.keys(env).find((k) => k.toLowerCase() === 'path') ?? 'PATH';
  const dirs = [
    join(homedir(), '.npm-global', 'bin'), // standalone CLIs installed for the runner (opencode, claude) come first
    join(homedir(), '.opencode', 'bin'), // OpenChamber-managed opencode lives here; fallback only
    join(homedir(), '.cargo', 'bin'),
    join(homedir(), '.local', 'bin'), // agy
    join(homedir(), '.npm-global'), // agent CLIs on Windows (npm -g --prefix ~/.npm-global)
  ].filter(existsSync);
  // /usr/bin first on macOS/Linux: agent bin/ folders on the owner Mac can shadow git with a broken shim
  // (see scripts/doctor.sh). On Windows those POSIX dirs are meaningless segments, so skip them and let
  // gitUsrBin append Git for Windows' tools instead.
  const systemDirs = IS_WIN ? [] : ['/usr/bin', '/bin'];
  env[pathKey] = [...systemDirs, ...dirs, env[pathKey], ...gitUsrBin(env[pathKey])].join(delimiter);
  const out = { ...env, ...extra };
  // Persisted API keys for headless runs (chmod 600, owner machine only): values already in the
  // environment win; the file only fills gaps (see STATE.md owner setup item).
  const keysFile = join(homedir(), '.config', 'spiral-agent', 'keys.env');
  if (existsSync(keysFile)) {
    try {
      for (const line of readFileSync(keysFile, 'utf8').split(/\r?\n/)) {
        const m = /^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)=(.*)$/.exec(line);
        if (!m) continue;
        const val = m[2].trim().replace(/^["']|["']$/g, '');
        if (!(m[1] in out)) out[m[1]] = val;
      }
    } catch {
      // unreadable keys file: environment values already present stand; usage probes report unknown
    }
  }
  return out;
}

/**
 * Environment for a headless harness launch. For opencode, strip OPENCODE_CONFIG: the desktop app's
 * managed config (V2 permissions) leaks through process.env and the headless V1 CLI dies on it
 * ("V2 permissions are not supported by OpenCode V1") — dispatchers previously needed a manual
 * `env -u OPENCODE_CONFIG` (see spiral-orchestrate skill). Other harnesses keep the full env.
 */
export function harnessLaunchEnv(h, extraEnv = {}) {
  const env = toolEnv({ ...(h.env ?? {}), ...extraEnv });
  if (h.name === 'opencode') delete env.OPENCODE_CONFIG;
  return env;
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
