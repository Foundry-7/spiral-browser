//! Filesystem path confinement for confined processes and downloads.
//!
//! Provenance (ADR-0009): ported from Miton `policy/path.rs`
//! (`apps/desktop/src-tauri/src/policy/path.rs`, owner grant —
//! `docs/decisions/0009-miton-salvage.md`), recast for Spiral's
//! renderer scratch directories and download targets. The portable
//! behaviour is the lift: a relative path supplied by untrusted
//! content is resolved inside one configured root or refused, and
//! the check is made on the canonicalised path so a symlink inside
//! the root cannot smuggle a write outside it.
//!
//! The confinement root must already exist (callers create the
//! scratch directory first). Resolution is strict about `..`
//! components: even a `..` that would land back inside the root is
//! refused, because accepting it makes the verdict depend on
//! symlink state the caller has not checked. Absolute input paths
//! are refused for the same reason — confinement roots are the only
//! absolute paths this module ever produces.

use std::path::{Component, Path, PathBuf};

/// Why a path was refused by the confinement policy.
///
/// Every refusal is a value the caller surfaces; nothing here logs
/// and continues.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathDeny {
    /// The confinement root does not exist or is not a directory.
    #[error("confinement root {root:?} is not an existing directory: {reason}")]
    InvalidRoot {
        /// The refused root path.
        root: PathBuf,
        /// Why the root was refused.
        reason: String,
    },
    /// The input path was absolute; confinement only accepts
    /// root-relative paths.
    #[error("path {path:?} is absolute; confinement accepts root-relative paths only")]
    AbsolutePath {
        /// The refused input path.
        path: PathBuf,
    },
    /// The input path contained a `..` component.
    #[error("path {path:?} contains '..' and is refused outright")]
    ParentTraversal {
        /// The refused input path.
        path: PathBuf,
    },
    /// The resolved (canonicalised) path landed outside the root,
    /// normally through a symlink component.
    #[error("path {path:?} resolves outside confinement root {root:?}")]
    EscapesRoot {
        /// The refused input path.
        path: PathBuf,
        /// The canonical confinement root.
        root: PathBuf,
    },
}

/// True when `path` is `root` itself or lies under it, compared
/// component by component (so `/srv/root2` is not under `/srv/root`
/// even though the strings share a prefix).
#[must_use]
pub fn is_path_under(path: &Path, root: &Path) -> bool {
    let mut rest = path.components();
    for want in root.components() {
        match (rest.next(), want) {
            (Some(got), _) if got == want => {}
            _ => return false,
        }
    }
    true
}

/// Canonicalise `path`, resolving as much of it as exists on disk.
///
/// The longest existing prefix is canonicalised (following every
/// symlink in it) and the non-existing remainder is appended
/// verbatim. This is what lets [`PathConfinement::resolve`] catch a
/// symlink escape for a not-yet-created target file: the symlink
/// component exists, so it is resolved before the prefix check.
pub(crate) fn canonical_with_existing_ancestor(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match current.canonicalize() {
            Ok(canonical) => {
                let mut resolved = canonical;
                for part in remainder.iter().rev() {
                    resolved.push(part);
                }
                return resolved;
            }
            Err(_) => match (current.parent(), current.file_name()) {
                (Some(parent), Some(name)) if parent != current => {
                    remainder.push(name.to_os_string());
                    current = parent.to_path_buf();
                }
                _ => return path.to_path_buf(),
            },
        }
    }
}

/// A confinement root: every path resolved through it stays under
/// the canonical root directory.
#[derive(Debug, Clone)]
pub struct PathConfinement {
    root: PathBuf,
}

impl PathConfinement {
    /// Create a confinement rooted at an existing directory.
    ///
    /// # Errors
    ///
    /// Returns [`PathDeny::InvalidRoot`] when `root` does not exist
    /// or is not a directory.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, PathDeny> {
        let root = root.as_ref();
        let canonical = root.canonicalize().map_err(|e| PathDeny::InvalidRoot {
            root: root.to_path_buf(),
            reason: e.to_string(),
        })?;
        if !canonical.is_dir() {
            return Err(PathDeny::InvalidRoot {
                root: root.to_path_buf(),
                reason: "exists but is not a directory".to_string(),
            });
        }
        Ok(Self { root: canonical })
    }

    /// The canonical confinement root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve `relative` inside the confinement root.
    ///
    /// The result is not guaranteed to exist; it is guaranteed to
    /// be under the root after canonicalising every existing
    /// component (symlinks included).
    ///
    /// # Errors
    ///
    /// - [`PathDeny::AbsolutePath`] for absolute input,
    /// - [`PathDeny::ParentTraversal`] for any `..` component,
    /// - [`PathDeny::EscapesRoot`] when the canonicalised result
    ///   lands outside the root.
    pub fn resolve(&self, relative: &Path) -> Result<PathBuf, PathDeny> {
        if relative.is_absolute() {
            return Err(PathDeny::AbsolutePath {
                path: relative.to_path_buf(),
            });
        }
        let mut joined = self.root.clone();
        for component in relative.components() {
            match component {
                Component::Normal(part) => joined.push(part),
                Component::CurDir => {}
                Component::ParentDir => {
                    return Err(PathDeny::ParentTraversal {
                        path: relative.to_path_buf(),
                    });
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(PathDeny::AbsolutePath {
                        path: relative.to_path_buf(),
                    });
                }
            }
        }
        let resolved = canonical_with_existing_ancestor(&joined);
        if !is_path_under(&resolved, &self.root) {
            return Err(PathDeny::EscapesRoot {
                path: relative.to_path_buf(),
                root: self.root.clone(),
            });
        }
        Ok(resolved)
    }

    /// True when `path` (absolute, possibly not yet existing)
    /// resolves under the confinement root — the verdict
    /// [`PathConfinement::resolve`] would reach for the equivalent
    /// root-relative path.
    #[must_use]
    pub fn allows(&self, path: &Path) -> bool {
        let resolved = canonical_with_existing_ancestor(path);
        is_path_under(&resolved, &self.root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRoot {
        dir: PathBuf,
    }

    impl TestRoot {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "spiral-path-policy-test-{}-{label}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn component_prefix_is_not_string_prefix() {
        assert!(is_path_under(
            Path::new("/srv/root/file.txt"),
            Path::new("/srv/root")
        ));
        assert!(is_path_under(
            Path::new("/srv/root"),
            Path::new("/srv/root")
        ));
        assert!(!is_path_under(
            Path::new("/srv/root2/file.txt"),
            Path::new("/srv/root")
        ));
        assert!(!is_path_under(
            Path::new("/srv/root"),
            Path::new("/srv/root/sub")
        ));
    }

    #[test]
    fn resolve_accepts_plain_relative_paths() {
        let fixture = TestRoot::new("plain");
        let confinement = PathConfinement::new(&fixture.dir).unwrap();
        let resolved = confinement.resolve(Path::new("a/b.txt")).unwrap();
        assert!(is_path_under(&resolved, confinement.root()));
        assert!(resolved.ends_with("a/b.txt"), "got {resolved:?}");
        // The empty relative path is the root itself.
        assert_eq!(
            confinement.resolve(Path::new("")).unwrap(),
            confinement.root().to_path_buf()
        );
    }

    #[test]
    fn resolve_refuses_absolute_and_parent_paths() {
        let fixture = TestRoot::new("traversal");
        let confinement = PathConfinement::new(&fixture.dir).unwrap();
        assert!(matches!(
            confinement.resolve(Path::new("/etc/passwd")),
            Err(PathDeny::AbsolutePath { .. })
        ));
        assert!(matches!(
            confinement.resolve(Path::new("../escape.txt")),
            Err(PathDeny::ParentTraversal { .. })
        ));
        // Even a `..` that would land back inside is refused: the
        // verdict must not depend on intermediate symlink state.
        assert!(matches!(
            confinement.resolve(Path::new("a/../b.txt")),
            Err(PathDeny::ParentTraversal { .. })
        ));
    }

    #[test]
    fn resolve_refuses_symlink_escapes() {
        // Symlink creation is exercised on Unix; the textual
        // verdicts in the sibling tests hold everywhere.
        #[cfg(unix)]
        {
            let fixture = TestRoot::new("symlink");
            let outside = TestRoot::new("outside");
            std::fs::write(outside.dir.join("secret.txt"), "data").unwrap();
            std::os::unix::fs::symlink(&outside.dir, fixture.dir.join("link")).unwrap();
            let confinement = PathConfinement::new(&fixture.dir).unwrap();
            // Existing target through the symlink.
            assert!(matches!(
                confinement.resolve(Path::new("link/secret.txt")),
                Err(PathDeny::EscapesRoot { .. })
            ));
            // Not-yet-created target through the symlink: the existing
            // ancestor is canonicalised, so the escape is still caught.
            assert!(matches!(
                confinement.resolve(Path::new("link/new-file.txt")),
                Err(PathDeny::EscapesRoot { .. })
            ));
            assert!(!confinement.allows(&fixture.dir.join("link/secret.txt")));
            assert!(confinement.allows(&fixture.dir.join("plain.txt")));
        }
    }

    #[test]
    fn new_refuses_missing_and_file_roots() {
        let fixture = TestRoot::new("roots");
        let missing = fixture.dir.join("does-not-exist");
        assert!(matches!(
            PathConfinement::new(&missing),
            Err(PathDeny::InvalidRoot { .. })
        ));
        let file = fixture.dir.join("a-file.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(matches!(
            PathConfinement::new(&file),
            Err(PathDeny::InvalidRoot { .. })
        ));
    }
}
