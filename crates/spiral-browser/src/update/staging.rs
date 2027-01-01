//! Confined fetching, bundle extraction and the on-disk swap
//! (M3-31, ADR 0051).
//!
//! Fetching goes through the caller's [`Client`] — in
//! production the egress-confined client (loopback, private and
//! link-local destinations refused on the canonical URL and on
//! every resolved address, per hop, redirects included). This
//! module never executes what it downloads: the artefact is
//! streamed to a temporary file while an incremental SHA-256
//! hasher digests it, verified against the signed manifest,
//! then extracted as data into a fresh staging directory, and
//! applied later by rename-swapping bundle directories (see
//! `mod.rs`).

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

#[cfg(test)]
use std::io::Cursor;

use flate2::read::GzDecoder;
use spiral_crypto::Crypto;
use spiral_net::DnsResolver;
use spiral_network::Client;

use super::{UpdateError, MAX_EXTRACTED_BYTES};

/// Fetch `url` through `client`, refusing a non-2xx status and
/// any body longer than `cap` bytes. The transfer aborts the
/// moment the cap is exceeded, so a hostile or broken source
/// cannot fill memory or disk without bound. This is the one
/// fetch path for both the manifest and the artefact.
pub(crate) async fn fetch_capped(
    client: &Client<DnsResolver>,
    url: &str,
    cap: u64,
    what: &'static str,
) -> Result<Vec<u8>, UpdateError> {
    client.set_security_context(None);
    let mut response = client
        .get_streaming(url)
        .await
        .map_err(|err| UpdateError::Network(format!("{what} fetch from {url} failed: {err}")))?;
    if !(200..300).contains(&response.status()) {
        return Err(UpdateError::Network(format!(
            "{what} fetch from {url} returned HTTP {}",
            response.status()
        )));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .next_chunk()
        .await
        .map_err(|err| UpdateError::Network(format!("{what} fetch from {url} failed: {err}")))?
    {
        if body.len() as u64 + chunk.len() as u64 > cap {
            return Err(UpdateError::TooLarge(format!(
                "{what} from {url} exceeds the {cap}-byte cap"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Result of streaming a capped fetch into a file: how many
/// bytes were written and the SHA-256 digest of exactly those
/// bytes, computed incrementally as they arrived.
pub(crate) struct FetchedFile {
    /// Total bytes written to the file.
    pub(crate) bytes: u64,
    /// SHA-256 digest of the written bytes.
    pub(crate) sha256: [u8; 32],
}

/// Fetch `url` through `client` into `dest`, refusing a non-2xx
/// status and any body longer than `cap` bytes. The body is
/// streamed in chunks to `dest` while an incremental SHA-256
/// hasher digests it, so a large artefact is never held whole
/// in memory. A failure removes the partial `dest` file.
pub(crate) async fn fetch_capped_to_file(
    client: &Client<DnsResolver>,
    url: &str,
    dest: &Path,
    cap: u64,
    what: &'static str,
) -> Result<FetchedFile, UpdateError> {
    client.set_security_context(None);
    let result: Result<FetchedFile, UpdateError> =
        async {
            let mut response = client.get_streaming(url).await.map_err(|err| {
                UpdateError::Network(format!("{what} fetch from {url} failed: {err}"))
            })?;
            if !(200..300).contains(&response.status()) {
                return Err(UpdateError::Network(format!(
                    "{what} fetch from {url} returned HTTP {}",
                    response.status()
                )));
            }
            let mut file = std::fs::File::create(dest)?;
            let mut hasher = Crypto::new().sha256_hasher();
            let mut written: u64 = 0;
            while let Some(chunk) = response.next_chunk().await.map_err(|err| {
                UpdateError::Network(format!("{what} fetch from {url} failed: {err}"))
            })? {
                let new_total = written.checked_add(chunk.len() as u64).ok_or_else(|| {
                    UpdateError::TooLarge(format!("{what} from {url} exceeds the {cap}-byte cap"))
                })?;
                if new_total > cap {
                    return Err(UpdateError::TooLarge(format!(
                        "{what} from {url} exceeds the {cap}-byte cap"
                    )));
                }
                file.write_all(&chunk)?;
                hasher.update(&chunk);
                written = new_total;
            }
            file.flush()?;
            Ok(FetchedFile {
                bytes: written,
                sha256: hasher.finalize(),
            })
        }
        .await;
    if result.is_err() {
        if let Err(err) = std::fs::remove_file(dest) {
            if err.kind() != std::io::ErrorKind::NotFound {
                log::warn!("removing partial fetch {} failed: {err}", dest.display());
            }
        }
    }
    result
}

/// Stream the file at `path` through the incremental SHA-256
/// hasher, returning its byte length and digest without reading
/// it whole into memory.
pub(crate) fn hash_file(path: &Path) -> Result<(u64, [u8; 32]), UpdateError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Crypto::new().sha256_hasher();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        total = total
            .checked_add(read as u64)
            .ok_or_else(|| UpdateError::TooLarge("artefact length overflows u64".to_string()))?;
    }
    Ok((total, hasher.finalize()))
}

/// Extract a gzipped tar artefact into `dest` (created fresh;
/// it must not already hold a bundle) and return the bundle
/// path: `dest` plus the archive's single top-level entry.
///
/// The archive is treated as hostile until proven otherwise:
/// two validation passes run before anything is written —
/// every entry name must be relative with no `..` component,
/// symlink and hardlink entries are refused (release bundles
/// are link-free by construction, ADR 0051), the entry count
/// and summed sizes stay under caps, and there is exactly one
/// top-level entry (the bundle). Only then is a fresh reader
/// unpacked into `dest`.
#[cfg(test)]
pub(crate) fn extract_bundle(artefact: &[u8], dest: &Path) -> Result<PathBuf, UpdateError> {
    extract_bundle_capped(artefact, dest, MAX_EXTRACTED_BYTES)
}

/// [`extract_bundle`] with an explicit extracted-size cap (the
/// production cap is [`super::MAX_EXTRACTED_BYTES`]; tests pass
/// a tiny one).
#[cfg(test)]
pub(crate) fn extract_bundle_capped(
    artefact: &[u8],
    dest: &Path,
    max_extracted: u64,
) -> Result<PathBuf, UpdateError> {
    extract_with(|| Ok(Cursor::new(artefact)), dest, max_extracted)
}

/// [`extract_bundle`] over an artefact archive already on disk,
/// reading it through [`std::fs::File`] instead of a buffered
/// byte slice.
pub(crate) fn extract_bundle_file(
    artefact_path: &Path,
    dest: &Path,
) -> Result<PathBuf, UpdateError> {
    extract_with(
        || {
            std::fs::File::open(artefact_path).map_err(|err| {
                UpdateError::Extract(format!("open {}: {err}", artefact_path.display()))
            })
        },
        dest,
        MAX_EXTRACTED_BYTES,
    )
}

fn extract_with<R, F>(open: F, dest: &Path, max_extracted: u64) -> Result<PathBuf, UpdateError>
where
    R: Read,
    F: Fn() -> Result<R, UpdateError>,
{
    let top_level = validate_archive(open()?, max_extracted)?;
    if dest.exists() {
        return Err(UpdateError::Extract(format!(
            "extraction destination {} already exists",
            dest.display()
        )));
    }
    std::fs::create_dir_all(dest)
        .map_err(|err| UpdateError::Extract(format!("create {}: {err}", dest.display())))?;
    let unpack = |dest: &Path| -> Result<(), UpdateError> {
        let decoder = GzDecoder::new(open()?);
        let mut archive = tar::Archive::new(decoder);
        archive
            .unpack(dest)
            .map_err(|err| UpdateError::Extract(format!("unpack failed: {err}")))
    };
    if let Err(err) = unpack(dest) {
        // A failed extraction leaves nothing plausible behind.
        let _ = std::fs::remove_dir_all(dest);
        return Err(err);
    }
    let bundle = dest.join(top_level);
    if !bundle.is_dir() {
        let _ = std::fs::remove_dir_all(dest);
        return Err(UpdateError::Extract(format!(
            "archive top level {} is not a directory bundle",
            bundle.display()
        )));
    }
    Ok(bundle)
}

/// Validate the archive's entry table; returns the single
/// top-level component name.
fn validate_archive<R: Read>(reader: R, max_extracted: u64) -> Result<String, UpdateError> {
    let decoder = GzDecoder::new(reader);
    let mut archive = tar::Archive::new(decoder);
    let mut top: Option<String> = None;
    let mut total: u64 = 0;
    let mut entries: u64 = 0;
    for entry in archive
        .entries()
        .map_err(|err| UpdateError::Extract(format!("archive does not read: {err}")))?
    {
        let entry = entry.map_err(|err| UpdateError::Extract(format!("bad entry: {err}")))?;
        entries += 1;
        if entries > 100_000 {
            return Err(UpdateError::Extract(
                "archive has more than 100000 entries".to_string(),
            ));
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(UpdateError::Extract(format!(
                "link entry {:?} refused: release bundles are link-free",
                entry.path().map(|p| p.to_string_lossy().into_owned())
            )));
        }
        let path = entry
            .path()
            .map_err(|err| UpdateError::Extract(format!("entry path unreadable: {err}")))?
            .into_owned();
        let mut first: Option<String> = None;
        for component in path.components() {
            match component {
                Component::Normal(part) => {
                    if first.is_none() {
                        first = Some(part.to_string_lossy().into_owned());
                    }
                }
                other => {
                    return Err(UpdateError::Extract(format!(
                        "entry path {} contains a {:?} component",
                        path.display(),
                        other
                    )));
                }
            }
        }
        let Some(first) = first else {
            return Err(UpdateError::Extract(format!(
                "entry path {} has no name component",
                path.display()
            )));
        };
        match &top {
            None => top = Some(first),
            Some(existing) if *existing == first => {}
            Some(existing) => {
                return Err(UpdateError::Extract(format!(
                    "archive has two top levels: {existing:?} and {first:?}"
                )));
            }
        }
        let entry_size = entry
            .header()
            .size()
            .map_err(|err| UpdateError::Extract(format!("entry size unreadable: {err}")))?;
        total = total
            .checked_add(entry_size)
            .ok_or_else(|| UpdateError::Extract("archive sizes overflow".to_string()))?;
        if total > max_extracted {
            return Err(UpdateError::Extract(format!(
                "extracted size exceeds the {max_extracted}-byte cap"
            )));
        }
    }
    top.ok_or_else(|| UpdateError::Extract("archive is empty".to_string()))
}

/// Copy a file or directory tree (the staged bundle may live on
/// another filesystem than its install parent, where rename
/// cannot cross). Symlinks are followed for their target's
/// content — by construction the staged tree contains none
/// ([`extract_bundle`] refused link entries).
pub(crate) fn copy_tree(source: &Path, dest: &Path) -> Result<(), UpdateError> {
    let metadata = std::fs::metadata(source)?;
    if !metadata.is_dir() {
        std::fs::copy(source, dest).map_err(UpdateError::Io)?;
        return Ok(());
    }
    std::fs::create_dir_all(dest).map_err(UpdateError::Io)?;
    for entry in std::fs::read_dir(source).map_err(UpdateError::Io)? {
        let entry = entry.map_err(UpdateError::Io)?;
        copy_tree(&entry.path(), &dest.join(entry.file_name()))?;
    }
    Ok(())
}

/// Remove a file or directory tree.
pub(crate) fn remove_path(path: &Path) -> Result<(), UpdateError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(UpdateError::Io(err)),
    };
    if metadata.is_dir() {
        std::fs::remove_dir_all(path).map_err(UpdateError::Io)
    } else {
        std::fs::remove_file(path).map_err(UpdateError::Io)
    }
}

/// Sibling scratch name for bundle `current` under `tag`
/// (`<name> .<tag>` next to it): same directory, so the final
/// renames never cross filesystems.
pub(crate) fn sibling(current: &Path, tag: &str) -> PathBuf {
    let stem = current
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Spiral".to_string());
    let extension = current
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    current.with_file_name(format!("{stem}.{tag}{extension}"))
}

/// Undo preparing `prepared` after a failed swap, whatever
/// could have failed. A copied tree is deleted; a renamed tree
/// (same filesystem, so the original staged path no longer
/// exists) is renamed back to `staged`. Cleanup failures are
/// logged — the primary swap error is what the caller returns.
fn cleanup_prepared(prepared: &Path, staged: &Path, copied: bool) {
    if copied {
        if let Err(err) = remove_path(prepared) {
            log::warn!(
                "removing prepared copy {} failed: {err}",
                prepared.display()
            );
        }
        return;
    }
    if prepared.symlink_metadata().is_err() {
        return;
    }
    if let Err(err) = std::fs::rename(prepared, staged) {
        log::warn!(
            "restoring staged bundle to {} from prepared {} failed: {err}; prepared bundle kept",
            staged.display(),
            prepared.display()
        );
    }
}

/// Swap the staged bundle into `current`'s place, keeping the
/// replaced build at `backup` for a possible rollback.
///
/// `staged` is first brought next to `current` (rename when on
/// the same filesystem, copy otherwise), then two renames
/// inside that directory perform the swap: `current` →
/// `backup`, prepared → `current`. Any failure after preparing
/// (including a partial cross-filesystem copy) restores or
/// removes the prepared tree either way, so a failed swap
/// never strands a sibling that blocks the next attempt; the
/// caller records the outcome either way — nothing is silently
/// lost.
pub(crate) fn swap_bundles(
    current: &Path,
    staged: &Path,
    backup: &Path,
    tag: &str,
) -> Result<(), UpdateError> {
    if backup.exists() || backup.symlink_metadata().is_ok() {
        return Err(UpdateError::Swap(format!(
            "backup path {} already exists; refusing to clobber it",
            backup.display()
        )));
    }
    if !current.exists() {
        return Err(UpdateError::Swap(format!(
            "current bundle {} does not exist",
            current.display()
        )));
    }
    if !staged.exists() {
        return Err(UpdateError::Swap(format!(
            "staged bundle {} does not exist",
            staged.display()
        )));
    }
    let prepared = sibling(current, &format!("update-staged-{tag}"));
    if prepared.exists() {
        return Err(UpdateError::Swap(format!(
            "staging sibling {} already exists",
            prepared.display()
        )));
    }
    // Bring the new bundle next to the current one. A rename
    // within one filesystem is atomic; across filesystems
    // (profile staging dir vs install parent) copy instead,
    // and only the final in-directory renames are load-bearing.
    let copied = match std::fs::rename(staged, &prepared) {
        Ok(()) => false,
        Err(_) => match copy_tree(staged, &prepared) {
            Ok(()) => true,
            Err(err) => {
                // A partial copy must not survive to block the
                // next swap attempt at the prepared sibling.
                if let Err(cleanup_err) = remove_path(&prepared) {
                    log::warn!(
                        "removing partial prepared copy {} failed: {cleanup_err}",
                        prepared.display()
                    );
                }
                return Err(err);
            }
        },
    };
    if let Err(err) = std::fs::rename(current, backup) {
        cleanup_prepared(&prepared, staged, copied);
        return Err(UpdateError::Swap(format!(
            "cannot move current bundle {} aside: {err}",
            current.display()
        )));
    }
    if let Err(err) = std::fs::rename(&prepared, current) {
        // Put the previous build back before reporting.
        let restored = std::fs::rename(backup, current);
        cleanup_prepared(&prepared, staged, copied);
        return Err(UpdateError::Swap(format!(
            "cannot install staged bundle at {}: {err} (restore previous bundle: {})",
            current.display(),
            match restored {
                Ok(()) => "restored".to_string(),
                Err(restore_err) => {
                    format!(
                        "FAILED ({restore_err}); previous build kept at {}",
                        backup.display()
                    )
                }
            }
        )));
    }
    Ok(())
}

/// Undo [`swap_bundles`]: move the failed new build aside,
/// rename `backup` back to `current`, and delete the failed
/// build. Rollback is local only — it never fetches anything.
pub(crate) fn rollback_bundles(current: &Path, backup: &Path) -> Result<(), UpdateError> {
    if !backup.exists() {
        return Err(UpdateError::Swap(format!(
            "backup bundle {} does not exist; cannot roll back",
            backup.display()
        )));
    }
    let trash = sibling(current, "update-rollback-trash");
    if trash.exists() {
        return Err(UpdateError::Swap(format!(
            "rollback trash {} already exists; refusing",
            trash.display()
        )));
    }
    if current.exists() {
        std::fs::rename(current, &trash).map_err(|err| {
            UpdateError::Swap(format!(
                "cannot move failed bundle {} aside: {err}",
                current.display()
            ))
        })?;
    }
    if let Err(err) = std::fs::rename(backup, current) {
        let restored = if trash.exists() {
            std::fs::rename(&trash, current)
        } else {
            Ok(())
        };
        return Err(UpdateError::Swap(format!(
            "cannot restore previous bundle from {}: {err} (put failed bundle back: {})",
            backup.display(),
            match restored {
                Ok(()) => "restored".to_string(),
                Err(restore_err) => format!("FAILED ({restore_err})"),
            }
        )));
    }
    if trash.exists() {
        remove_path(&trash)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-built ustar archive (the `tar` writer refuses to
    /// emit hostile paths, which is exactly what the refusal
    /// tests need to feed the validator).
    fn raw_tar(entries: &[(&str, u8, &[u8], &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (path, typeflag, data, linkname) in entries {
            assert!(path.len() < 100, "test paths stay in the name field");
            let mut header = [0u8; 512];
            header[..path.len()].copy_from_slice(path.as_bytes());
            header[100..108].copy_from_slice(b"0000755\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size = format!("{:011o}", data.len());
            header[124..135].copy_from_slice(size.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            for byte in &mut header[148..156] {
                *byte = b' ';
            }
            header[156] = *typeflag;
            header[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let sum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
            let chksum = format!("{:06o}", sum);
            header[148..154].copy_from_slice(chksum.as_bytes());
            header[154] = 0;
            header[155] = b' ';
            out.extend_from_slice(&header);
            out.extend_from_slice(data);
            let padding = (512 - (data.len() % 512)) % 512;
            out.extend(std::iter::repeat_n(0u8, padding));
        }
        out.extend_from_slice(&[0u8; 1024]);
        out
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    /// Build a gzipped tar of regular files from
    /// `(path, bytes)` pairs, returning the artefact bytes.
    fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let entries: Vec<(&str, u8, &[u8], &str)> = files
            .iter()
            .map(|(path, bytes)| (*path, b'0', *bytes, ""))
            .collect();
        gz(&raw_tar(&entries))
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spiral-update-staging-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn extraction_lands_one_bundle_with_its_files() {
        let artefact = tar_gz(&[
            ("Spiral.app/Contents/MacOS/spiral-browser", b"new binary"),
            ("Spiral.app/Contents/Info.plist", b"<plist/>"),
        ]);
        let root = temp_dir("extract-ok");
        let dest = root.join("staged-0.2.0");
        let bundle = extract_bundle(&artefact, &dest).expect("extract");
        assert_eq!(bundle, dest.join("Spiral.app"));
        assert_eq!(
            std::fs::read(bundle.join("Contents/MacOS/spiral-browser")).expect("binary"),
            b"new binary"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extraction_from_a_file_lands_the_same_bundle() {
        let artefact = tar_gz(&[
            ("Spiral.app/Contents/MacOS/spiral-browser", b"new binary"),
            ("Spiral.app/Contents/Info.plist", b"<plist/>"),
        ]);
        let root = temp_dir("extract-file");
        let archive = root.join("artefact.tar.gz");
        std::fs::write(&archive, &artefact).expect("write archive");
        let dest = root.join("staged-0.2.0");
        let bundle = extract_bundle_file(&archive, &dest).expect("extract from file");
        assert_eq!(bundle, dest.join("Spiral.app"));
        assert_eq!(
            std::fs::read(bundle.join("Contents/MacOS/spiral-browser")).expect("binary"),
            b"new binary"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_hash_matches_whole_buffer_hash_and_length() {
        let root = temp_dir("hash-file");
        let path = root.join("artefact.bin");
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).expect("write artefact");
        let (len, digest) = hash_file(&path).expect("hash file");
        assert_eq!(len, bytes.len() as u64);
        assert_eq!(digest, Crypto::new().sha256(&bytes));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extraction_refuses_traversal_absolute_links_and_two_tops() {
        let root = temp_dir("extract-bad");
        let cases: Vec<Vec<u8>> = vec![
            tar_gz(&[("../evil", b"x")]),
            tar_gz(&[("Spiral.app/../../evil", b"x")]),
            tar_gz(&[("/abs/evil", b"x")]),
            tar_gz(&[("One.app/a", b"x"), ("Two.app/b", b"y")]),
            tar_gz(&[]),
        ];
        for (index, artefact) in cases.iter().enumerate() {
            let dest = root.join(format!("case-{index}"));
            match extract_bundle(artefact, &dest) {
                Err(UpdateError::Extract(_)) => {}
                other => panic!("case {index}: expected Extract refusal, got {other:?}"),
            }
            assert!(!dest.exists(), "case {index}: nothing left behind");
        }
        // A symlink entry (typeflag `2`), built by hand.
        let artefact = gz(&raw_tar(&[("Spiral.app/link", b'2', b"", "/etc")]));
        match extract_bundle(&artefact, &root.join("link-case")) {
            Err(UpdateError::Extract(_)) => {}
            other => panic!("expected Extract refusal for symlink, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extraction_obeys_the_size_cap() {
        let artefact = tar_gz(&[("Spiral.app/big", b"0123456789")]);
        let root = temp_dir("extract-cap");
        match extract_bundle_capped(&artefact, &root.join("dest"), 4) {
            Err(UpdateError::Extract(_)) => {}
            other => panic!("expected Extract refusal for cap, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_and_rollback_restore_the_previous_bundle() {
        let root = temp_dir("swap");
        let current = root.join("Spiral.app");
        let staged = root.join("incoming").join("Spiral.app");
        let backup = root.join("Spiral.app.backup-0.2.0");
        std::fs::create_dir_all(current.join("Contents/MacOS")).expect("current");
        std::fs::write(current.join("Contents/MacOS/spiral-browser"), b"old").expect("old");
        std::fs::create_dir_all(staged.join("Contents/MacOS")).expect("staged");
        std::fs::write(staged.join("Contents/MacOS/spiral-browser"), b"new").expect("new");

        swap_bundles(&current, &staged, &backup, "0.2.0").expect("swap");
        assert_eq!(
            std::fs::read(current.join("Contents/MacOS/spiral-browser")).expect("new"),
            b"new"
        );
        assert_eq!(
            std::fs::read(backup.join("Contents/MacOS/spiral-browser")).expect("backup"),
            b"old"
        );

        rollback_bundles(&current, &backup).expect("rollback");
        assert_eq!(
            std::fs::read(current.join("Contents/MacOS/spiral-browser")).expect("old back"),
            b"old"
        );
        assert!(!backup.exists(), "backup consumed by rollback");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_refuses_to_clobber_an_existing_backup() {
        let root = temp_dir("swap-clobber");
        let current = root.join("Spiral.app");
        let staged = root.join("Spiral.app");
        let backup = root.join("Spiral.app.backup-0.2.0");
        std::fs::create_dir_all(&current).expect("current");
        std::fs::write(current.join("marker"), b"old").expect("old");
        std::fs::create_dir_all(&backup).expect("backup");
        match swap_bundles(&current, &staged, &backup, "0.2.0") {
            Err(UpdateError::Swap(_)) => {}
            other => panic!("expected Swap refusal, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(current.join("marker")).expect("untouched"),
            b"old"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_failure_after_preparing_restores_the_staged_bundle() {
        // Failure injection: the backup's parent directory does
        // not exist, so the first in-directory rename fails
        // after the staged tree was already renamed next to the
        // current bundle. The prepared sibling must be put
        // back at the staged path — not stranded — so a retry
        // with a reachable backup succeeds.
        let root = temp_dir("swap-failure");
        let current = root.join("Spiral.app");
        let staged = root.join("incoming").join("Spiral.app");
        std::fs::create_dir_all(current.join("Contents/MacOS")).expect("current");
        std::fs::write(current.join("Contents/MacOS/spiral-browser"), b"old").expect("old");
        std::fs::create_dir_all(staged.join("Contents/MacOS")).expect("staged");
        std::fs::write(staged.join("Contents/MacOS/spiral-browser"), b"new").expect("new");
        let prepared = sibling(&current, "update-staged-0.2.0");
        let unreachable_backup = root.join("missing-dir").join("Spiral.app.backup-0.2.0");

        match swap_bundles(&current, &staged, &unreachable_backup, "0.2.0") {
            Err(UpdateError::Swap(_)) => {}
            other => panic!("expected Swap refusal, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(current.join("Contents/MacOS/spiral-browser")).expect("still old"),
            b"old",
            "current bundle untouched by the failed swap"
        );
        assert_eq!(
            std::fs::read(staged.join("Contents/MacOS/spiral-browser")).expect("staged restored"),
            b"new",
            "prepared tree restored to the staged path"
        );
        assert!(
            !prepared.exists(),
            "no prepared sibling stranded to block the next attempt"
        );

        let backup = root.join("Spiral.app.backup-0.2.0");
        swap_bundles(&current, &staged, &backup, "0.2.0").expect("retry succeeds");
        assert_eq!(
            std::fs::read(current.join("Contents/MacOS/spiral-browser")).expect("new"),
            b"new"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
