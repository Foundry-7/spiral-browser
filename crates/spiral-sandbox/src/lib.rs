//! Spiral Browser — Process Sandboxing
//!
//! Real OS confinement for renderer processes, replacing the
//! Phase 1 placeholder whose `init()` logged the platform name
//! and set `active = true` without applying anything.
//!
//! Two layers, both fail-closed:
//!
//! - [`path_policy`] — filesystem path confinement (the Miton
//!   `policy/path.rs` port, ADR-0009): root-relative resolution
//!   that refuses absolute paths, `..` traversal, and symlink
//!   escapes, on the canonicalised path.
//! - [`confinement`] — OS confinement profiles (the Miton
//!   `shell_confinement/` port, ADR-0009): one platform-neutral
//!   [`confinement::ConfinementProfile`] rendered to Seatbelt
//!   (macOS, enforced at spawn through `sandbox-exec`),
//!   Landlock + seccomp-bpf (Linux, applied by the in-package
//!   `spiral-sandbox-linuxlaunch` supervisor binary, ADR 0037;
//!   specs in `confinement::linux`), and Job Objects +
//!   AppContainer tokens (Windows, applied through the
//!   `spiral-sandbox-winlaunch` supervisor crate; specs in
//!   `confinement::windows`). [`confinement::spawn::spawn_confined`]
//!   applies the profile where an applicator exists and refuses
//!   to spawn anywhere else.
//!
//! Per ADR 0008 this crate is the enforcement half of the hybrid
//! isolation model: untrusted web content runs in per-site
//! renderer processes confined by these profiles; shared typed
//! contexts are reserved for trusted and agent workspaces and are
//! never the default for arbitrary web content.

pub mod confinement;
pub mod path_policy;

pub use confinement::{ConfinementError, ConfinementProfile, NetworkAccess};
pub use path_policy::{PathConfinement, PathDeny};
