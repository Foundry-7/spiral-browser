# ADR 0037 — Linux sandbox applicator and the confined renderer spawn

- **Date:** 2026-12-21
- **Status:** Accepted
- **Task:** M3-08 (integration wave I-3; closes ADR 0033's I-3 exit)
- **Builds on:** ADR 0008 (hybrid isolation), ADR 0028 (Windows
  AppContainer supervisor), ADR 0034 (macOS deny-default Seatbelt)

## Context

After M3-19 the shell navigates through per-site renderer
processes, but `RendererHost` spawned them with a plain
`Command`: the OS confinement M2 built (Seatbelt, Landlock/
seccomp specs, Windows AppContainer) was never applied to the
program the browser actually launches. Wave I-3's remaining
work was the spawn edge on all three platforms plus the one
missing applicator: Linux, where the M2-13 Landlock/seccomp
renderings were tested as data and `spawn_confined` failed
closed.

Two constraints shaped the Linux design:

- The workspace keeps zero `unsafe` in engine crates
  (AGENTS.md §6). Applying Landlock/seccomp in a forked child
  via `CommandExt::pre_exec` needs an `unsafe` block, because
  `pre_exec` is an unsafe std API.
- Since M3-19 the renderer process owns fetching. A
  network-denied profile (the M2-13 `renderer()` preset form)
  would confine the renderer out of its own job.

## Decision

**Linux: supervisor-exec applicator.** A new in-package
binary, `spiral-sandbox-linuxlaunch`, mirrors the Windows
winlaunch shape: `spawn_confined` spawns it with the profile
as CLI flags; it restricts itself (Landlock `restrict_self`
through the `landlock` crate, then a seccomp filter through
`seccompiler`, both safe APIs), signals readiness through a
ready file inside the profile's first writable root, and
execs the confined program. The returned `Child` is the
program's own pid. Any failure before exec is a typed error
and nothing is execed.

Two spec entries are applicator-shaped, recorded rather than
hidden in `confinement::linux`:

- `execve` is not seccomp-denied (the supervisor's own exec is
  the transition, and seccomp cannot count to one). Post-exec
  execs are gated by Landlock: `Execute` is handled and
  granted only on the program path plus the loader runtime
  directories (`/usr/lib` and kin, never `/usr/bin`), so
  exec of system programs fails `EACCES`. `execveat` *is*
  seccomp-denied.
- `clone` is flag-filtered, not blanket-denied: thread
  creation is `clone` with `CLONE_THREAD`, so the filter
  denies clone shapes without that bit when child processes
  are forbidden. `clone3` is denied with `ENOSYS` (a stacked
  second filter), not `EPERM`: glibc ≥2.34 `pthread_create`
  falls back from `clone3` to `clone` only on `ENOSYS`.
  `fork`/`vfork` are denied outright.

The handled Landlock set is pinned at ABI v4 (Linux 6.7) with
`HardRequirement`: newer kernels enforce it fully (checked
via `RestrictionStatus` before exec); older kernels refuse
the spawn. TCP bind/connect rights (ABI v4) are handled:
denied with no rules under a network-deny profile, and
bind-only under a network-allow profile (connect open for
fetch, listen denied). UDP rights stay unhandled so DNS
keeps working. Under network-deny the seccomp filter also
denies INET `socket` creation (AF_UNIX remains for IPC).

**Spawn edge: the host profile.** `RendererHost` now spawns
every renderer through `spawn_confined` with the deny-default
renderer preset rooted at a per-renderer scratch directory,
plus: the IPC-socket exception (Unix), the profile directory
read/write when the host has one (the M3-22 HSTS store), and
`NetworkAccess::Allow` — deliberately, because the renderer
owns fetching since M3-19. The preset's network-deny form
remains the profile `confined_renderer` proves for probe
programs; production confinement denies filesystem escape
and child-process creation, while egress *policy* stays with
the renderer's M3-22 `SecurityContext`. On macOS the
deny-default rendering additionally allows mach-lookup of
`com.apple.SystemConfiguration.configd` under network-allow
profiles (traced in-session: hickory's resolver init reads
the system-configuration dynamic store; without it every
navigation errored before dialling) and the resolver reads
`/etc/resolv.conf` + `/etc/hosts` as literal file allows.

## Consequences

- All three platform applicators are real and fail-closed:
  a missing helper, an old kernel, or any applicator error
  refuses the spawn instead of running the renderer
  unconfined. There is no unconfined fallback anywhere in
  the host.
- `renderer_host_confined` proves both directions per
  platform: the real renderer navigates (fetch + HSTS
  persistence) under confinement, and a probe program
  spawned by the same host profile cannot write outside its
  roots or exec another program. Windows read confinement
  is not claimed (ADR 0028: AppContainer grants are
  write-side; world-readable files stay readable), and the
  test asserts no read denial there.
- Linux kernel floor is 6.7 for confined spawning; below it
  the browser refuses to render untrusted content rather
  than render it unconfined (classification still fails
  closed to per-site processes, which then refuse to spawn).
- New dependencies, Linux-target only: `landlock` 0.4,
  `seccompiler` 0.5, `libc` 0.2 (deny-clean).
- Windows IPC: an AppContainer renderer is refused by the
  default named-pipe DACL (measured on `test-windows`: the
  handshake connect timed out). The pipe instance is now
  created eagerly at bind (`spiral-ipc`); the browser passes
  the server handle *value* through the profile
  (`ipc_pipe_handle`), and winlaunch — before resuming the
  child — duplicates it and grants the derived AppContainer
  SID read+write on the handle. By-name security APIs reject
  pipes (`SE_FILE_OBJECT` → `ERROR_INVALID_PARAMETER`,
  `SE_KERNEL_OBJECT` → `ERROR_BAD_PATHNAME`, both measured),
  hence the handle route. No `unsafe` outside winlaunch.
  The same `test-windows` evidence chain shows loopback
  fetch needs the private-network-client/server capability
  alongside internetClient (internetClient alone times out
  on 127.0.0.1); winlaunch grants both under a
  network-allow profile.
