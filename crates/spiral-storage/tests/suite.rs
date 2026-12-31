//! End-to-end storage suite exercise through the public API:
//! one partitioned origin using local storage, IndexedDB, and
//! OPFS, then a snapshot restore into a fresh engine and a
//! site-data clear.

use spiral_context::{Origin, StorageDurability, StorageKey};
use spiral_storage::{
    IdbKey, IdbKeyRange, IdbStoreOptions, OpfsNodeKind, ProfileMode, QuotaConfig, SessionId,
    StorageEngine, StorageError,
};

fn first_party(url: &str) -> StorageKey {
    StorageKey::first_party(Origin::parse(url).expect("test origin parses"))
}

#[test]
fn suite_exercise_across_areas_snapshot_and_clear() {
    let mut engine = StorageEngine::with_config(
        ProfileMode::Persistent,
        QuotaConfig::new(1 << 20, 1 << 22, 1 << 20),
    )
    .expect("config valid");

    let site = first_party("https://app.example.com/?next=/home");

    // Local Storage.
    engine
        .local_set(None, &site, "theme", "dark")
        .expect("local set");
    assert_eq!(
        engine.local_get(None, &site, "theme").expect("local get"),
        Some("dark".to_string())
    );

    // IndexedDB with an auto-increment store written atomically.
    engine.idb_open(None, &site, "notes", 1).expect("open db");
    engine
        .idb_create_store(
            None,
            &site,
            "notes",
            "entries",
            IdbStoreOptions {
                auto_increment: true,
                key_path: None,
            },
        )
        .expect("create store");
    let keys = engine
        .idb_put_many(
            None,
            &site,
            "notes",
            "entries",
            vec![(None, b"first".to_vec()), (None, b"second".to_vec())],
        )
        .expect("put many");
    assert_eq!(keys, vec![IdbKey::Number(1.0), IdbKey::Number(2.0)]);
    let range = IdbKeyRange::bound(Some(IdbKey::Number(2.0)), None, false, false);
    let ranged = engine
        .idb_get_all(None, &site, "notes", "entries", Some(&range))
        .expect("range read");
    assert_eq!(ranged, vec![(IdbKey::Number(2.0), b"second".to_vec())]);

    // OPFS.
    engine
        .opfs_create_dir_all(None, &site, "drafts/incoming")
        .expect("mkdir");
    engine
        .opfs_write_file(None, &site, "drafts/incoming/note.txt", b"saving")
        .expect("write file");
    let entries = engine
        .opfs_list_dir(None, &site, "drafts/incoming")
        .expect("list");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, OpfsNodeKind::File);
    assert_eq!(entries[0].name, "note.txt");

    // Durability + estimate add up across the pool.
    assert!(engine.persist(None, &site).expect("persist granted"));
    assert!(engine.persisted(None, &site).expect("persisted reads back"));
    assert_eq!(
        engine
            .durability(None, &site)
            .expect("durability reads back"),
        StorageDurability::Persistent
    );
    let estimate = engine.estimate(None).expect("estimate");
    assert_eq!(estimate.quota_bytes, 1 << 22);
    assert_eq!(
        estimate.usage_bytes,
        engine.usage_for(None, &site).expect("usage")
    );
    assert!(estimate.usage_bytes > 0);
    assert_eq!(estimate.partition_count, 1);

    // Snapshot → fresh engine → every area reads back.
    let bytes = engine.snapshot().expect("snapshot");
    let mut restored = StorageEngine::new(ProfileMode::Persistent);
    restored.restore_snapshot(&bytes).expect("restore");
    assert_eq!(
        restored.local_get(None, &site, "theme").expect("local"),
        Some("dark".to_string())
    );
    assert_eq!(
        restored.idb_count(None, &site, "notes", "entries").unwrap(),
        2
    );
    assert_eq!(
        restored
            .opfs_read_file(None, &site, "drafts/incoming/note.txt")
            .expect("opfs read"),
        b"saving".to_vec()
    );
    assert!(restored.persisted(None, &site).expect("persisted"));

    // Corrupt snapshot bytes are rejected, not swallowed.
    assert!(matches!(
        restored.restore_snapshot(b"junk"),
        Err(StorageError::InvalidState(_))
    ));

    // Clearing the origin removes every partition of it.
    let origin = Origin::parse("https://app.example.com").expect("origin");
    assert_eq!(restored.clear_origin(&origin), 1);
    assert_eq!(restored.local_get(None, &site, "theme").unwrap(), None);
    assert!(restored.idb_list_databases(None, &site).unwrap().is_empty());
}

#[test]
fn ephemeral_engine_destroys_session_data_end_to_end() {
    let mut engine = StorageEngine::new(ProfileMode::Ephemeral);
    let site = first_party("https://disposable.example.com");
    let session = SessionId(42);

    engine
        .local_set(Some(session), &site, "k", "v")
        .expect("ephemeral local set");
    engine
        .session_set(session, &site, "s", "v")
        .expect("session set");
    engine
        .opfs_write_file(Some(session), &site, "f.bin", b"bytes")
        .expect("ephemeral opfs write");

    engine.end_session(session);

    assert_eq!(
        engine.local_get(Some(session), &site, "k").expect("get"),
        None
    );
    assert_eq!(engine.session_get(session, &site, "s"), None);
    assert!(matches!(
        engine.opfs_read_file(Some(session), &site, "f.bin"),
        Err(StorageError::NotFound(_))
    ));
    assert!(!engine.persist(Some(session), &site).expect("persist"));
}
