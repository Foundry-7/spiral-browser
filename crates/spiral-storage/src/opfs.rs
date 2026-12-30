//! OPFS subset: a per-partition virtual file system with
//! directories and byte files, inside the engine's unified quota
//! pool.
//!
//! This module is the synchronous engine substrate for the
//! Origin Private File System. The JavaScript-facing handles
//! (`FileSystemDirectoryHandle`, writable streams, sync access
//! handles) are Vortex binding work; the operations here are the
//! ones those handles will call:
//!
//! - Paths are `/`-separated, relative to the partition's OPFS
//!   root. `.` and empty components collapse; `..` pops a
//!   component and is an error if it would escape the root.
//! - `opfs_create_dir_all` is the `mkdir -p` the
//!   `getDirectoryHandle({create: true})` walk performs;
//!   `opfs_create_dir` is single-level creation that errors when
//!   the parent is missing or the target already exists.
//! - File writes replace contents atomically with respect to
//!   quota: a write that cannot fit (even after eviction) fails
//!   before the file is touched, leaving prior contents intact.
//! - File bytes and entry-name lengths count against the same
//!   per-partition quota as Local Storage and IndexedDB.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use spiral_context::StorageKey;

use crate::config::SessionId;
use crate::engine::StorageEngine;
use crate::error::{Result, StorageError};

/// Whether an OPFS entry is a directory or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpfsNodeKind {
    /// A directory (the root is always a directory).
    Directory,
    /// A regular file with byte contents.
    File,
}

/// One OPFS entry as reported by listing or stat: its base name
/// (empty for the root), kind, and size in bytes (file contents;
/// directories report 0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpfsEntry {
    /// Base name within its parent directory; empty for the root.
    pub name: String,
    /// Directory or file.
    pub kind: OpfsNodeKind,
    /// Byte size for files; 0 for directories.
    pub size: u64,
}

/// One node of the in-memory OPFS tree. The root is always a
/// `Directory`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum OpfsNode {
    Directory(BTreeMap<String, OpfsNode>),
    File(Vec<u8>),
}

impl OpfsNode {
    pub(crate) fn empty_root() -> Self {
        Self::Directory(BTreeMap::new())
    }

    /// Accounted bytes: file contents plus every entry name.
    pub(crate) fn usage(&self) -> u64 {
        match self {
            Self::File(bytes) => bytes.len() as u64,
            Self::Directory(entries) => entries
                .iter()
                .map(|(name, node)| (name.len() as u64).saturating_add(node.usage()))
                .fold(0u64, u64::saturating_add),
        }
    }

    fn kind(&self) -> OpfsNodeKind {
        match self {
            Self::Directory(_) => OpfsNodeKind::Directory,
            Self::File(_) => OpfsNodeKind::File,
        }
    }

    fn size(&self) -> u64 {
        match self {
            Self::File(bytes) => bytes.len() as u64,
            Self::Directory(_) => 0,
        }
    }
}

/// Normalise an OPFS path into components relative to the root.
/// Empty components and `.` collapse; `..` pops one component and
/// errors when there is nothing to pop (the path would escape the
/// root). A NUL byte in any component is a data error.
pub(crate) fn normalize_path(path: &str) -> Result<Vec<String>> {
    let mut components: Vec<String> = Vec::new();
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if components.pop().is_none() {
                return Err(StorageError::Data(format!(
                    "path \"{path}\" escapes the OPFS root"
                )));
            }
            continue;
        }
        if segment.contains('\0') {
            return Err(StorageError::Data(format!(
                "path \"{path}\" contains a NUL byte"
            )));
        }
        components.push(segment.to_string());
    }
    Ok(components)
}

fn lookup<'a>(root: &'a OpfsNode, components: &[String]) -> Option<&'a OpfsNode> {
    let mut current = root;
    for component in components {
        match current {
            OpfsNode::Directory(entries) => {
                current = entries.get(component)?;
            }
            OpfsNode::File(_) => return None,
        }
    }
    Some(current)
}

fn parent_mut<'a>(
    root: &'a mut OpfsNode,
    components: &[String],
) -> Result<&'a mut BTreeMap<String, OpfsNode>> {
    let mut current = root;
    for component in &components[..components.len() - 1] {
        match current {
            OpfsNode::Directory(entries) => {
                current = entries.get_mut(component).ok_or_else(|| {
                    StorageError::NotFound(format!(
                        "directory \"{}\" does not exist",
                        components.join("/")
                    ))
                })?;
            }
            OpfsNode::File(_) => {
                return Err(StorageError::InvalidState(format!(
                    "\"{}\" is a file, not a directory",
                    components.join("/")
                )));
            }
        }
    }
    match current {
        OpfsNode::Directory(entries) => Ok(entries),
        OpfsNode::File(_) => Err(StorageError::InvalidState(format!(
            "\"{}\" is a file, not a directory",
            components.join("/")
        ))),
    }
}

impl StorageEngine {
    /// Create one directory level. The parent must already exist
    /// as a directory; creating an existing entry is a
    /// [`StorageError::Constraint`] error, and the root itself
    /// cannot be created.
    pub fn opfs_create_dir(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        if components.is_empty() {
            return Err(StorageError::Constraint(
                "the OPFS root directory already exists".to_string(),
            ));
        }
        let name = components.last().expect("non-empty checked").clone();
        if self
            .partition_of(&pool_key)
            .is_some_and(|partition| lookup(&partition.opfs_root, &components).is_some())
        {
            return Err(StorageError::Constraint(format!(
                "\"{}\" already exists",
                components.join("/")
            )));
        }
        // Parent must exist: validate the walk before mutating.
        match self.partition_of(&pool_key) {
            Some(partition) => {
                let parent = &components[..components.len() - 1];
                match lookup(&partition.opfs_root, parent) {
                    Some(OpfsNode::Directory(_)) => {}
                    Some(OpfsNode::File(_)) => {
                        return Err(StorageError::InvalidState(format!(
                            "\"{}\" is a file, not a directory",
                            parent.join("/")
                        )));
                    }
                    None => {
                        return Err(StorageError::NotFound(format!(
                            "parent directory \"{}\" does not exist",
                            parent.join("/")
                        )));
                    }
                }
            }
            None => {
                if components.len() > 1 {
                    return Err(StorageError::NotFound(format!(
                        "parent directory \"{}\" does not exist",
                        components[..components.len() - 1].join("/")
                    )));
                }
            }
        }
        self.ensure_capacity(&pool_key, name.len() as i128)?;
        let partition = self.get_or_create_partition(&pool_key);
        let parent = parent_mut(&mut partition.opfs_root, &components)?;
        parent.insert(name, OpfsNode::Directory(BTreeMap::new()));
        self.touch(&pool_key);
        Ok(())
    }

    /// Create a directory and every missing ancestor (`mkdir -p`).
    /// An existing directory at the full path is success; an
    /// existing file anywhere along the path is an error.
    pub fn opfs_create_dir_all(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        if components.is_empty() {
            // The root always exists.
            self.touch(&pool_key);
            return Ok(());
        }
        // Find the first missing component, erroring on files.
        let mut missing_from: Option<usize> = None;
        if let Some(partition) = self.partition_of(&pool_key) {
            let mut current = &partition.opfs_root;
            for (index, component) in components.iter().enumerate() {
                match current {
                    OpfsNode::Directory(entries) => match entries.get(component) {
                        Some(node) => {
                            let is_last = index == components.len() - 1;
                            if !is_last && node.kind() == OpfsNodeKind::File {
                                return Err(StorageError::InvalidState(format!(
                                    "\"{}\" is a file, not a directory",
                                    components[..=index].join("/")
                                )));
                            }
                            if is_last && node.kind() == OpfsNodeKind::File {
                                return Err(StorageError::InvalidState(format!(
                                    "\"{}\" is a file, not a directory",
                                    components.join("/")
                                )));
                            }
                            current = node;
                        }
                        None => {
                            missing_from = Some(index);
                            break;
                        }
                    },
                    OpfsNode::File(_) => {
                        return Err(StorageError::InvalidState(format!(
                            "\"{}\" is a file, not a directory",
                            components.join("/")
                        )));
                    }
                }
            }
        } else {
            missing_from = Some(0);
        }
        let Some(start) = missing_from else {
            self.touch(&pool_key);
            return Ok(());
        };
        let delta: i128 = components[start..]
            .iter()
            .map(|name| name.len() as i128)
            .sum();
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        let mut current = &mut partition.opfs_root;
        for component in &components {
            match current {
                OpfsNode::Directory(entries) => {
                    current = entries
                        .entry(component.clone())
                        .or_insert_with(|| OpfsNode::Directory(BTreeMap::new()));
                }
                OpfsNode::File(_) => {
                    return Err(StorageError::InvalidState(
                        "path traverses a file".to_string(),
                    ));
                }
            }
        }
        self.touch(&pool_key);
        Ok(())
    }

    /// Create or replace a file's contents. The parent directory
    /// must exist. A write that cannot fit its quota fails before
    /// the file is touched, preserving prior contents.
    pub fn opfs_write_file(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
        contents: &[u8],
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        if components.is_empty() {
            return Err(StorageError::InvalidState(
                "the OPFS root is a directory".to_string(),
            ));
        }
        let name = components.last().expect("non-empty checked").clone();
        let delta = match self.partition_of(&pool_key) {
            Some(partition) => {
                let parent = &components[..components.len() - 1];
                match lookup(&partition.opfs_root, parent) {
                    Some(OpfsNode::Directory(_)) => {}
                    Some(OpfsNode::File(_)) => {
                        return Err(StorageError::InvalidState(format!(
                            "\"{}\" is a file, not a directory",
                            parent.join("/")
                        )));
                    }
                    None => {
                        return Err(StorageError::NotFound(format!(
                            "parent directory \"{}\" does not exist",
                            parent.join("/")
                        )));
                    }
                }
                match lookup(&partition.opfs_root, &components) {
                    Some(OpfsNode::File(old)) => contents.len() as i128 - old.len() as i128,
                    Some(OpfsNode::Directory(_)) => {
                        return Err(StorageError::InvalidState(format!(
                            "\"{}\" is a directory",
                            components.join("/")
                        )));
                    }
                    None => name.len() as i128 + contents.len() as i128,
                }
            }
            None => {
                if components.len() > 1 {
                    return Err(StorageError::NotFound(format!(
                        "parent directory \"{}\" does not exist",
                        components[..components.len() - 1].join("/")
                    )));
                }
                name.len() as i128 + contents.len() as i128
            }
        };
        self.ensure_capacity(&pool_key, delta)?;
        let partition = self.get_or_create_partition(&pool_key);
        let parent = parent_mut(&mut partition.opfs_root, &components)?;
        parent.insert(name, OpfsNode::File(contents.to_vec()));
        self.touch(&pool_key);
        Ok(())
    }

    /// Read a file's full contents.
    pub fn opfs_read_file(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<Vec<u8>> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        let contents = match self
            .partition_of(&pool_key)
            .and_then(|partition| lookup(&partition.opfs_root, &components))
        {
            Some(OpfsNode::File(bytes)) => bytes.clone(),
            Some(OpfsNode::Directory(_)) => {
                return Err(StorageError::InvalidState(format!(
                    "\"{}\" is a directory",
                    components.join("/")
                )));
            }
            None => {
                return Err(StorageError::NotFound(format!(
                    "file \"{}\" does not exist",
                    components.join("/")
                )));
            }
        };
        self.touch(&pool_key);
        Ok(contents)
    }

    /// Remove a file (not a directory — use `opfs_remove_dir`).
    pub fn opfs_remove_file(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        if components.is_empty() {
            return Err(StorageError::InvalidState(
                "the OPFS root is a directory".to_string(),
            ));
        }
        let name = components.last().expect("non-empty checked").clone();
        let exists_as_file = matches!(
            self.partition_of(&pool_key)
                .and_then(|partition| lookup(&partition.opfs_root, &components)),
            Some(OpfsNode::File(_))
        );
        if !exists_as_file {
            if let Some(OpfsNode::Directory(_)) = self
                .partition_of(&pool_key)
                .and_then(|partition| lookup(&partition.opfs_root, &components))
            {
                return Err(StorageError::InvalidState(format!(
                    "\"{}\" is a directory, not a file",
                    components.join("/")
                )));
            }
            return Err(StorageError::NotFound(format!(
                "file \"{}\" does not exist",
                components.join("/")
            )));
        }
        let partition = self
            .partition_of_mut(&pool_key)
            .expect("existence checked above");
        let parent = parent_mut(&mut partition.opfs_root, &components)?;
        parent.remove(&name);
        self.touch(&pool_key);
        Ok(())
    }

    /// Remove a directory and everything under it. The root
    /// itself cannot be removed.
    pub fn opfs_remove_dir(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<()> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        if components.is_empty() {
            return Err(StorageError::InvalidState(
                "cannot remove the OPFS root".to_string(),
            ));
        }
        let name = components.last().expect("non-empty checked").clone();
        match self
            .partition_of(&pool_key)
            .and_then(|partition| lookup(&partition.opfs_root, &components))
        {
            Some(OpfsNode::Directory(_)) => {}
            Some(OpfsNode::File(_)) => {
                return Err(StorageError::InvalidState(format!(
                    "\"{}\" is a file, not a directory",
                    components.join("/")
                )));
            }
            None => {
                return Err(StorageError::NotFound(format!(
                    "directory \"{}\" does not exist",
                    components.join("/")
                )));
            }
        }
        let partition = self
            .partition_of_mut(&pool_key)
            .expect("existence checked above");
        let parent = parent_mut(&mut partition.opfs_root, &components)?;
        parent.remove(&name);
        self.touch(&pool_key);
        Ok(())
    }

    /// List one directory's entries, sorted by name (the BTreeMap
    /// order). The empty path lists the root.
    pub fn opfs_list_dir(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<Vec<OpfsEntry>> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        let entries = match self
            .partition_of(&pool_key)
            .and_then(|partition| lookup(&partition.opfs_root, &components))
        {
            Some(OpfsNode::Directory(children)) => children
                .iter()
                .map(|(name, node)| OpfsEntry {
                    name: name.clone(),
                    kind: node.kind(),
                    size: node.size(),
                })
                .collect(),
            Some(OpfsNode::File(_)) => {
                return Err(StorageError::InvalidState(format!(
                    "\"{}\" is a file, not a directory",
                    components.join("/")
                )));
            }
            None => {
                if components.is_empty() {
                    // No partition yet: the root exists and is empty.
                    Vec::new()
                } else {
                    return Err(StorageError::NotFound(format!(
                        "directory \"{}\" does not exist",
                        components.join("/")
                    )));
                }
            }
        };
        self.touch(&pool_key);
        Ok(entries)
    }

    /// Stat one entry; the empty path stats the root.
    pub fn opfs_stat(
        &mut self,
        session: Option<SessionId>,
        key: &StorageKey,
        path: &str,
    ) -> Result<OpfsEntry> {
        let pool_key = self.pool_key(session, key)?;
        let components = normalize_path(path)?;
        let entry = match self
            .partition_of(&pool_key)
            .and_then(|partition| lookup(&partition.opfs_root, &components))
        {
            Some(node) => OpfsEntry {
                name: components.last().cloned().unwrap_or_default(),
                kind: node.kind(),
                size: node.size(),
            },
            None => {
                if components.is_empty() {
                    OpfsEntry {
                        name: String::new(),
                        kind: OpfsNodeKind::Directory,
                        size: 0,
                    }
                } else {
                    return Err(StorageError::NotFound(format!(
                        "\"{}\" does not exist",
                        components.join("/")
                    )));
                }
            }
        };
        self.touch(&pool_key);
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProfileMode;
    use crate::engine::test_support::{origin_key, Quota};

    fn engine() -> StorageEngine {
        StorageEngine::with_config(ProfileMode::Persistent, Quota::tiny().config())
            .expect("tiny config valid")
    }

    #[test]
    fn path_normalisation_collapses_and_rejects_escape() {
        assert_eq!(normalize_path("").unwrap(), Vec::<String>::new());
        assert_eq!(normalize_path("/").unwrap(), Vec::<String>::new());
        assert_eq!(
            normalize_path("a//b/./c").unwrap(),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(normalize_path("a/../b").unwrap(), vec!["b".to_string()]);
        assert!(matches!(
            normalize_path("../escape"),
            Err(StorageError::Data(_))
        ));
        assert!(matches!(
            normalize_path("a/../../escape"),
            Err(StorageError::Data(_))
        ));
        assert!(matches!(normalize_path("a\0b"), Err(StorageError::Data(_))));
    }

    #[test]
    fn dirs_files_and_listing_round_trip() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.opfs_create_dir_all(None, &key, "docs/2026").unwrap();
        engine
            .opfs_write_file(None, &key, "docs/2026/note.txt", b"hello")
            .unwrap();
        assert_eq!(
            engine
                .opfs_read_file(None, &key, "docs/2026/note.txt")
                .unwrap(),
            b"hello".to_vec()
        );
        let listing = engine.opfs_list_dir(None, &key, "docs").unwrap();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].name, "2026");
        assert_eq!(listing[0].kind, OpfsNodeKind::Directory);

        let stat = engine.opfs_stat(None, &key, "docs/2026/note.txt").unwrap();
        assert_eq!(stat.kind, OpfsNodeKind::File);
        assert_eq!(stat.size, 5);

        // Rewriting replaces contents.
        engine
            .opfs_write_file(None, &key, "docs/2026/note.txt", b"hi")
            .unwrap();
        assert_eq!(
            engine
                .opfs_read_file(None, &key, "docs/2026/note.txt")
                .unwrap(),
            b"hi".to_vec()
        );
    }

    #[test]
    fn single_level_create_dir_requires_parent_and_uniqueness() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        assert!(matches!(
            engine.opfs_create_dir(None, &key, "a/b"),
            Err(StorageError::NotFound(_))
        ));
        engine.opfs_create_dir(None, &key, "a").unwrap();
        engine.opfs_create_dir(None, &key, "a/b").unwrap();
        assert!(matches!(
            engine.opfs_create_dir(None, &key, "a/b"),
            Err(StorageError::Constraint(_))
        ));
        assert!(matches!(
            engine.opfs_create_dir(None, &key, ""),
            Err(StorageError::Constraint(_))
        ));
    }

    #[test]
    fn write_requires_existing_parent_directory() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        assert!(matches!(
            engine.opfs_write_file(None, &key, "missing/f.txt", b"x"),
            Err(StorageError::NotFound(_))
        ));
        engine
            .opfs_write_file(None, &key, "root.txt", b"x")
            .unwrap();
        assert!(matches!(
            engine.opfs_write_file(None, &key, "root.txt/child", b"x"),
            Err(StorageError::InvalidState(_))
        ));
        engine.opfs_create_dir_all(None, &key, "dir").unwrap();
        assert!(matches!(
            engine.opfs_write_file(None, &key, "dir", b"x"),
            Err(StorageError::InvalidState(_))
        ));
    }

    #[test]
    fn removals_respect_kind_and_root() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        engine.opfs_create_dir_all(None, &key, "tree/sub").unwrap();
        engine
            .opfs_write_file(None, &key, "tree/sub/f", b"x")
            .unwrap();
        assert!(matches!(
            engine.opfs_remove_file(None, &key, "tree/sub"),
            Err(StorageError::InvalidState(_))
        ));
        assert!(matches!(
            engine.opfs_remove_dir(None, &key, ""),
            Err(StorageError::InvalidState(_))
        ));
        engine.opfs_remove_dir(None, &key, "tree").unwrap();
        assert!(matches!(
            engine.opfs_stat(None, &key, "tree"),
            Err(StorageError::NotFound(_))
        ));
        assert!(matches!(
            engine.opfs_remove_file(None, &key, "tree/sub/f"),
            Err(StorageError::NotFound(_))
        ));
    }

    #[test]
    fn root_listing_and_stat_work_before_any_write() {
        let mut engine = engine();
        let key = origin_key("https://example.com");
        assert!(engine.opfs_list_dir(None, &key, "").unwrap().is_empty());
        let root = engine.opfs_stat(None, &key, "").unwrap();
        assert_eq!(root.kind, OpfsNodeKind::Directory);
        assert_eq!(root.name, "");
    }

    #[test]
    fn quota_failed_write_preserves_prior_contents() {
        // Tiny quota: per-partition 64 bytes, total 1 MiB.
        let mut engine = StorageEngine::with_config(
            ProfileMode::Persistent,
            Quota::new(64, 1 << 20, 64).config(),
        )
        .unwrap();
        let key = origin_key("https://example.com");
        engine
            .opfs_write_file(None, &key, "f", b"12345678")
            .unwrap();
        // 8 + 1 (name) used; a 100-byte rewrite cannot fit 64.
        assert!(matches!(
            engine.opfs_write_file(None, &key, "f", &[b'x'; 100]),
            Err(StorageError::QuotaExceeded { .. })
        ));
        assert_eq!(
            engine.opfs_read_file(None, &key, "f").unwrap(),
            b"12345678".to_vec()
        );
    }
}
