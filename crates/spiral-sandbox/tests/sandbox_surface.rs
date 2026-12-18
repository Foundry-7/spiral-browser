//! Integration tests for the `spiral-sandbox` public surface.

use std::path::Path;

use spiral_sandbox::confinement::seatbelt::render_seatbelt;
use spiral_sandbox::path_policy::PathConfinement;
use spiral_sandbox::{ConfinementProfile, NetworkAccess};

#[test]
fn renderer_profile_renders_seatbelt_with_denies() {
    let scratch = std::env::temp_dir();
    let profile = ConfinementProfile::renderer(&scratch, "/usr/bin/spiral-renderer")
        .with_ipc_socket(scratch.join("ipc.sock"));
    assert_eq!(profile.network, NetworkAccess::Deny);
    let rendered = render_seatbelt(&profile).unwrap();
    assert!(rendered.contains("(deny network*)"));
    assert!(rendered.contains("unix-socket"));
}

#[test]
fn path_confinement_resolves_inside_root() {
    let root = std::env::temp_dir();
    let confinement = PathConfinement::new(&root).unwrap();
    assert!(confinement.root().is_absolute());
    let resolved = confinement
        .resolve(Path::new("spiral-surface-test.txt"))
        .unwrap();
    assert!(confinement.allows(&resolved));
}
