//! Provenance (ADR-0009): clean-room Rust port guided by Miton's
//! agent specifications under the owner grant
//! (`docs/decisions/0009-miton-salvage.md`). No Miton source text
//! is reproduced here; behaviour is re-derived from the documented
//! contracts and reimplemented from scratch.
//!
//! Append-only, tamper-evident egress ledger. Every entry is one
//! JSON line carrying a sequence number, the previous entry's
//! hash, and its own SHA-256 over the canonical entry — editing,
//! deleting, or reordering history breaks
//! [`EgressLedger::verify`]. Payloads are recorded as SHA-256
//! digests only: the ledger proves *that* bytes left and *which*
//! bytes (by digest) without retaining them, so the audit trail
//! itself never becomes a second copy of user content.
//!
//! Appends are write-ahead: the line is written, flushed, and
//! `sync_all`-ed before the call returns, so a recorded egress
//! is durable before the caller acts on it (provider requests
//! record "pending" before sending and "complete"/"refused"
//! after — see `crate::provider`).

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use spiral_crypto::Crypto;
use thiserror::Error;

/// One ledger line (on disk and in memory). `payload_sha256` is
/// the only trace of the payload; `subject` is a host, tool
/// name, or provider id — never a URL query or message text.
///
/// Spend entries (kind `"spend"`, recorded by
/// [`EgressLedger::append_spend_at`]) additionally carry the
/// priced amount and the token counters it was derived from.
/// Those numbers are not payload content, so they are stored
/// as typed fields rather than digests: the spend tracker
/// rebuilds its rolling windows from the ledger alone (the
/// audit source), across process restarts. Non-spend entries
/// leave them `None` and serialise exactly as before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub seq: u64,
    pub prev_hash: String,
    pub timestamp: u64,
    pub kind: String,
    pub subject: String,
    pub payload_sha256: String,
    pub outcome: String,
    pub entry_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_output_tokens: Option<u64>,
}

/// Ledger failures.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LedgerError {
    #[error("ledger I/O error: {0}")]
    Io(String),
    #[error("ledger tampered at seq {seq}: {reason}")]
    Tampered { seq: u64, reason: String },
    #[error("ledger malformed at line {line}: {reason}")]
    Malformed { line: u64, reason: String },
}

type LedgerResult<T> = Result<T, LedgerError>;

fn opt_material(value: &Option<u64>) -> String {
    value.map_or_else(String::new, |n| n.to_string())
}

fn entry_hash(entry: &LedgerEntry) -> String {
    let base = format!(
        "spiral-ledger-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        entry.seq,
        entry.prev_hash,
        entry.timestamp,
        entry.kind,
        entry.subject,
        entry.payload_sha256,
        entry.outcome
    );
    // Spend fields extend the hashed material only when
    // present, so chains written before spend entries existed
    // keep verifying byte-for-byte under the legacy formula.
    let carries_spend = entry.spend_microusd.is_some()
        || entry.spend_input_tokens.is_some()
        || entry.spend_output_tokens.is_some();
    let material = if carries_spend {
        format!(
            "{base}\nspend-v1\n{}\n{}\n{}",
            opt_material(&entry.spend_microusd),
            opt_material(&entry.spend_input_tokens),
            opt_material(&entry.spend_output_tokens)
        )
    } else {
        base
    };
    Crypto.sha256_hex(material.as_bytes())
}

fn genesis_hash() -> String {
    Crypto.sha256_hex(b"spiral-ledger-genesis-v1")
}

struct LedgerState {
    seq: u64,
    prev_hash: String,
}

/// Append-only hash-chained ledger backed by one JSONL file.
pub struct EgressLedger {
    path: PathBuf,
    file: Mutex<File>,
    state: Mutex<LedgerState>,
}

// Manual Debug: the file handle is not meaningfully printable.
impl std::fmt::Debug for EgressLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EgressLedger")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl EgressLedger {
    /// Open (creating if needed) the ledger at `path`, verifying
    /// any existing chain first. A tampered or malformed
    /// existing file is refused, never silently truncated.
    pub fn open(path: impl AsRef<Path>) -> LedgerResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| LedgerError::Io(format!("create {}: {e}", parent.display())))?;
            }
        }
        let (seq, prev_hash) = if path.exists() {
            let entries = read_entries(&path)?;
            verify_entries(&entries)?;
            match entries.last() {
                Some(last) => (last.seq + 1, last.entry_hash.clone()),
                None => (0, genesis_hash()),
            }
        } else {
            (0, genesis_hash())
        };
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| LedgerError::Io(format!("open {}: {e}", path.display())))?;
        Ok(Self {
            path,
            file: Mutex::new(file),
            state: Mutex::new(LedgerState { seq, prev_hash }),
        })
    }

    /// The ledger file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Number of entries recorded by this handle's view.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.state.lock().expect("ledger mutex poisoned").seq
    }

    /// Whether the ledger is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Append an entry at the current wall-clock time. `payload`
    /// contributes only its SHA-256 digest.
    pub fn append(
        &self,
        kind: &str,
        subject: &str,
        payload: &[u8],
        outcome: &str,
    ) -> LedgerResult<LedgerEntry> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.append_at(kind, subject, payload, outcome, now)
    }

    /// Append an entry with an explicit timestamp (tests,
    /// deterministic replays). Write-ahead: the line is flushed
    /// and synced before this returns.
    pub fn append_at(
        &self,
        kind: &str,
        subject: &str,
        payload: &[u8],
        outcome: &str,
        timestamp: u64,
    ) -> LedgerResult<LedgerEntry> {
        self.append_record(kind, subject, payload, outcome, timestamp, None)
    }

    /// Append one priced spend event at an explicit timestamp:
    /// kind `"spend"`, subject the grant id, outcome
    /// `"complete"`, with the micro-USD amount and token
    /// counters stored as typed fields. This is the write half
    /// of the spend tracker's audit source (see
    /// `crate::spend_window`); the empty payload contributes
    /// only the digest of no bytes.
    pub fn append_spend_at(
        &self,
        grant_id: &str,
        spend_microusd: u64,
        input_tokens: u64,
        output_tokens: u64,
        timestamp: u64,
    ) -> LedgerResult<LedgerEntry> {
        self.append_record(
            "spend",
            grant_id,
            b"",
            "complete",
            timestamp,
            Some((spend_microusd, input_tokens, output_tokens)),
        )
    }

    fn append_record(
        &self,
        kind: &str,
        subject: &str,
        payload: &[u8],
        outcome: &str,
        timestamp: u64,
        spend: Option<(u64, u64, u64)>,
    ) -> LedgerResult<LedgerEntry> {
        let mut state = self.state.lock().expect("ledger mutex poisoned");
        let (spend_microusd, spend_input_tokens, spend_output_tokens) = match spend {
            Some((microusd, input, output)) => (Some(microusd), Some(input), Some(output)),
            None => (None, None, None),
        };
        let mut entry = LedgerEntry {
            seq: state.seq,
            prev_hash: state.prev_hash.clone(),
            timestamp,
            kind: kind.to_string(),
            subject: subject.to_string(),
            payload_sha256: Crypto.sha256_hex(payload),
            outcome: outcome.to_string(),
            entry_hash: String::new(),
            spend_microusd,
            spend_input_tokens,
            spend_output_tokens,
        };
        entry.entry_hash = entry_hash(&entry);
        let line = serde_json::to_string(&entry)
            .map_err(|e| LedgerError::Io(format!("serialise entry: {e}")))?;
        {
            let mut file = self.file.lock().expect("ledger mutex poisoned");
            file.write_all(line.as_bytes())
                .and_then(|()| file.write_all(b"\n"))
                .and_then(|()| file.flush())
                .and_then(|()| file.sync_all())
                .map_err(|e| LedgerError::Io(format!("append {}: {e}", self.path.display())))?;
        }
        state.seq += 1;
        state.prev_hash = entry.entry_hash.clone();
        Ok(entry)
    }

    /// Re-read and verify the whole chain from disk. Returns
    /// the entry count. Any edit, deletion, reordering, or
    /// truncation mid-chain is reported, never repaired.
    pub fn verify(&self) -> LedgerResult<u64> {
        let entries = read_entries(&self.path)?;
        verify_entries(&entries)?;
        Ok(entries.len() as u64)
    }

    /// Read every entry (verified chain not implied — call
    /// [`Self::verify`] for tamper evidence).
    pub fn entries(&self) -> LedgerResult<Vec<LedgerEntry>> {
        read_entries(&self.path)
    }
}

fn read_entries(path: &Path) -> LedgerResult<Vec<LedgerEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file =
        File::open(path).map_err(|e| LedgerError::Io(format!("open {}: {e}", path.display())))?;
    let mut entries = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| LedgerError::Io(format!("read line {}: {e}", index + 1)))?;
        if line.trim().is_empty() {
            continue;
        }
        let entry: LedgerEntry =
            serde_json::from_str(&line).map_err(|e| LedgerError::Malformed {
                line: (index + 1) as u64,
                reason: e.to_string(),
            })?;
        entries.push(entry);
    }
    Ok(entries)
}

fn verify_entries(entries: &[LedgerEntry]) -> LedgerResult<()> {
    let mut prev = genesis_hash();
    for (index, entry) in entries.iter().enumerate() {
        let expected_seq = index as u64;
        if entry.seq != expected_seq {
            return Err(LedgerError::Tampered {
                seq: entry.seq,
                reason: format!("sequence gap: expected {expected_seq}"),
            });
        }
        if entry.prev_hash != prev {
            return Err(LedgerError::Tampered {
                seq: entry.seq,
                reason: "prev_hash does not match predecessor".to_string(),
            });
        }
        if entry_hash(entry) != entry.entry_hash {
            return Err(LedgerError::Tampered {
                seq: entry.seq,
                reason: "entry_hash mismatch (record was edited)".to_string(),
            });
        }
        prev = entry.entry_hash.clone();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ledger(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("spiral-ledger-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("ledger.jsonl")
    }

    #[test]
    fn appends_form_a_verifiable_chain() {
        let path = temp_ledger("chain");
        let ledger = EgressLedger::open(&path).expect("open");
        let first = ledger
            .append_at(
                "provider_request",
                "api.example.com",
                b"secret-prompt",
                "pending",
                100,
            )
            .expect("append 1");
        let second = ledger
            .append_at(
                "provider_response",
                "api.example.com",
                b"answer",
                "complete",
                101,
            )
            .expect("append 2");
        assert_eq!(first.seq, 0);
        assert_eq!(second.seq, 1);
        assert_eq!(second.prev_hash, first.entry_hash);
        assert_eq!(ledger.verify().expect("verify"), 2);
        // Digest-only: the payload text appears nowhere on disk.
        let on_disk = std::fs::read_to_string(&path).expect("read file");
        assert!(!on_disk.contains("secret-prompt"));
        assert!(!on_disk.contains("answer\"") || !on_disk.contains("\"answer\""));
        assert!(on_disk.contains(&first.payload_sha256));
        // Reopen continues the chain instead of restarting it.
        let reopened = EgressLedger::open(&path).expect("reopen");
        assert_eq!(reopened.len(), 2);
        let third = reopened
            .append_at(
                "provider_response",
                "api.example.com",
                b"x",
                "complete",
                102,
            )
            .expect("append 3");
        assert_eq!(third.seq, 2);
        assert_eq!(third.prev_hash, second.entry_hash);
        assert_eq!(reopened.verify().expect("verify"), 3);
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn tampered_history_is_refused_on_open() {
        let path = temp_ledger("tamper");
        let ledger = EgressLedger::open(&path).expect("open");
        ledger
            .append_at("k", "h", b"one", "complete", 1)
            .expect("a");
        ledger
            .append_at("k", "h", b"two", "complete", 2)
            .expect("b");
        drop(ledger);
        // Edit the first record's outcome after the fact.
        let raw = std::fs::read_to_string(&path).expect("read");
        let edited = raw.replacen("\"complete\"", "\"refused\"", 1);
        std::fs::write(&path, edited).expect("rewrite");
        let err = EgressLedger::open(&path).expect_err("must refuse");
        assert!(
            matches!(err, LedgerError::Tampered { seq: 0, .. }),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn deleted_middle_entry_breaks_the_chain() {
        let path = temp_ledger("gap");
        let ledger = EgressLedger::open(&path).expect("open");
        for i in 0..3u64 {
            ledger
                .append_at("k", "h", b"x", "complete", i)
                .expect("append");
        }
        drop(ledger);
        let lines: Vec<String> = std::fs::read_to_string(&path)
            .expect("read")
            .lines()
            .map(str::to_string)
            .collect();
        std::fs::write(&path, format!("{}\n{}\n", lines[0], lines[2])).expect("rewrite");
        let err = EgressLedger::open(&path).expect_err("must refuse");
        assert!(matches!(err, LedgerError::Tampered { .. }), "{err:?}");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn spend_entries_carry_typed_amounts_and_keep_legacy_hashes() {
        let path = temp_ledger("spend");
        let ledger = EgressLedger::open(&path).expect("open");
        let plain = ledger
            .append_at("provider_response", "api.example.com", b"x", "complete", 10)
            .expect("plain append");
        // Legacy entries hash under the pre-spend formula and
        // serialise without spend keys (migration invariant).
        let legacy_material = format!(
            "spiral-ledger-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            plain.seq,
            plain.prev_hash,
            plain.timestamp,
            plain.kind,
            plain.subject,
            plain.payload_sha256,
            plain.outcome
        );
        assert_eq!(
            plain.entry_hash,
            Crypto.sha256_hex(legacy_material.as_bytes())
        );
        assert_eq!(plain.spend_microusd, None);
        let spend = ledger
            .append_spend_at("grant-7", 12_500, 3000, 200, 20)
            .expect("spend append");
        assert_eq!(spend.kind, "spend");
        assert_eq!(spend.subject, "grant-7");
        assert_eq!(spend.spend_microusd, Some(12_500));
        assert_eq!(spend.spend_input_tokens, Some(3000));
        assert_eq!(spend.spend_output_tokens, Some(200));
        assert_eq!(spend.prev_hash, plain.entry_hash);
        assert_eq!(ledger.verify().expect("verify"), 2);
        let entries = ledger.entries().expect("read entries");
        assert_eq!(entries[1].spend_microusd, Some(12_500));
        // Editing a spend amount breaks the chain like any
        // other edit.
        drop(ledger);
        let raw = std::fs::read_to_string(&path).expect("read file");
        let edited = raw.replacen("12500", "12501", 1);
        assert_ne!(edited, raw, "fixture must contain the amount");
        std::fs::write(&path, edited).expect("rewrite");
        let err = EgressLedger::open(&path).expect_err("tampered spend must refuse");
        assert!(matches!(err, LedgerError::Tampered { .. }), "{err:?}");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }
}
