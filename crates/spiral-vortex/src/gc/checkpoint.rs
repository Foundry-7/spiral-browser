//! Bet-4 checkpoint spike: serialise and restore a `VortexHeap`.
//!
//! This module is the measurement artefact for the persistent-
//! renderer spike (M2-17, audit section 3), not a product feature:
//! it exists so the checkpoint/restore gates — restore p50 at most
//! 500 ms and snapshot write at most twice the live heap — can be
//! measured against the heap the engine actually has today.
//!
//! Scope, stated plainly. The serialiser covers the cell payloads
//! that heap allocations use today: strings and shapes, plus free
//! slots, slot versions, roots, and stack roots, so restored keys
//! keep resolving. Object cells are rejected with
//! `CheckpointError::UnsupportedObjectCell` rather than silently
//! dropped: object payloads embed cloned interpreter values, and
//! the interpreter does not allocate into this heap at all today
//! (see `runtime`), so a faithful object serialiser has no live
//! format to preserve yet. When heap-resident objects land, this
//! format gains an object record and the M2-17 gate re-runs;
//! until then every Bet-4 number from this module is a
//! string/shape-tier lower bound and the ADR says so.
//!
//! Format version 1 (all integers little-endian):
//!
//! - magic `SPRLCKP1` (8 bytes)
//! - `u32` arena count, including the interned arena
//! - `u32` next origin id
//! - per arena, in ascending origin-id order (interned origin 0
//!   first): `u16` origin id, `u32` accounted live bytes,
//!   `u32` slot count, then per slot: `u32` version, `u8` present,
//!   and when present a `u8` type tag (`3` string, `5` shape) and
//!   the payload — string: `u32` length plus bytes; shape: `u16`
//!   recorded cell size, `u16` next slot, `u32` property count,
//!   then properties sorted by key, each `u32` key length, key
//!   bytes, `u16` value
//! - per arena: `u32` root count and `(u32 slot, u32 version)`
//!   pairs, then the same for stack roots
//!
//! Restore rebuilds each arena's free list in ascending slot
//! order, so post-restore slot reuse pops in descending slot
//! order; keys, versions, roots, and accounted bytes are
//! preserved exactly, and accounted bytes are recomputed and
//! checked rather than trusted. Trailing bytes are rejected.

use std::collections::HashMap;

use super::arena::OriginArena;
use super::header::{CellHeader, CellType};
use super::heap::VortexHeap;
use super::key::{CellPayload, GcKey, Shape, TaggedCell};

const MAGIC: &[u8; 8] = b"SPRLCKP1";
const TAG_STRING: u8 = 3;
const TAG_SHAPE: u8 = 5;

/// Errors from checkpoint serialisation and restoration. Every
/// failure is reported, never swallowed: a snapshot that cannot be
/// written faithfully must not be written at all.
#[derive(Debug, thiserror::Error)]
pub enum CheckpointError {
    /// The input does not start with the format magic.
    #[error("checkpoint magic mismatch")]
    BadMagic,
    /// The input ended before a complete record was read.
    #[error("checkpoint truncated")]
    Truncated,
    /// Extra bytes follow the last arena record.
    #[error("checkpoint has trailing bytes")]
    TrailingBytes,
    /// The heap holds an object cell, which this spike serialiser
    /// does not support (see module documentation).
    #[error("unsupported object cell at origin {origin_id} slot {slot}")]
    UnsupportedObjectCell {
        /// Origin arena holding the object cell.
        origin_id: u16,
        /// Slot index of the object cell.
        slot: u32,
    },
    /// A byte string in the checkpoint is not valid UTF-8.
    #[error("invalid utf-8 in checkpoint: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    /// The checkpoint bytes are structurally inconsistent.
    #[error("corrupt checkpoint: {0}")]
    Corrupt(String),
}

/// Serialise a whole heap to checkpoint format version 1.
/// Deterministic: arenas are written in origin-id order and shape
/// properties in key order, so equal heaps serialise to equal
/// bytes.
pub fn serialise_heap(heap: &VortexHeap) -> Result<Vec<u8>, CheckpointError> {
    // A caller that allocated into origin 0 through the map would
    // otherwise serialise two origin-0 arenas (map plus interned),
    // which restore rejects; fail here, where the cause is clear.
    if heap.arena_map().contains_key(&0) {
        return Err(CheckpointError::Corrupt(
            "arena map holds an origin 0 arena colliding with the interned arena".to_string(),
        ));
    }
    let mut arena_refs: Vec<&OriginArena> = vec![heap.interned_arena()];
    let mut origin_ids: Vec<u16> = heap.arena_map().keys().copied().collect();
    origin_ids.sort_unstable();
    for id in origin_ids {
        if let Some(arena) = heap.arena_map().get(&id) {
            arena_refs.push(arena);
        }
    }

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(MAGIC);
    push_u32(
        &mut out,
        checked_u32(arena_refs.len(), "arena count".to_string())?,
    );
    push_u32(&mut out, u32::from(heap.next_origin_id()));
    for arena in &arena_refs {
        serialise_arena(arena, &mut out)?;
    }
    Ok(out)
}

fn serialise_arena(arena: &OriginArena, out: &mut Vec<u8>) -> Result<(), CheckpointError> {
    push_u16(out, arena.origin_id);
    // Lengths and counts are written as u32; a value above that
    // range would serialise truncated and fail restore, so reject
    // it on write instead ("a snapshot that cannot be written
    // faithfully must not be written at all").
    push_u32(
        out,
        checked_u32(
            arena.live_bytes,
            format!("accounted live bytes at origin {}", arena.origin_id),
        )?,
    );
    let slots = arena.slot_cells();
    let versions = arena.slot_versions();
    push_u32(
        out,
        checked_u32(
            slots.len(),
            format!("slot count at origin {}", arena.origin_id),
        )?,
    );
    for (index, slot) in slots.iter().enumerate() {
        push_u32(out, versions[index]);
        match slot {
            None => push_u8(out, 0),
            Some(cell) => {
                push_u8(out, 1);
                match &cell.payload {
                    CellPayload::Free => {
                        return Err(CheckpointError::Corrupt(format!(
                            "free payload in occupied slot at origin {} slot {}",
                            arena.origin_id, index
                        )));
                    }
                    CellPayload::String(text) => {
                        if text.len() as u64 != u64::from(cell.size) {
                            return Err(CheckpointError::Corrupt(format!(
                                "string size mismatch at origin {} slot {}",
                                arena.origin_id, index
                            )));
                        }
                        push_u8(out, TAG_STRING);
                        push_u32(
                            out,
                            checked_u32(
                                text.len(),
                                format!(
                                    "string length at origin {} slot {}",
                                    arena.origin_id, index
                                ),
                            )?,
                        );
                        out.extend_from_slice(text.as_bytes());
                    }
                    CellPayload::Shape(shape) => {
                        push_u8(out, TAG_SHAPE);
                        push_u16(out, cell.size);
                        push_u16(out, shape.next_slot);
                        push_u32(
                            out,
                            checked_u32(
                                shape.properties.len(),
                                format!(
                                    "shape property count at origin {} slot {}",
                                    arena.origin_id, index
                                ),
                            )?,
                        );
                        let mut entries: Vec<(&String, &u16)> = shape.properties.iter().collect();
                        entries.sort_by(|a, b| a.0.cmp(b.0));
                        for (key, value) in entries {
                            push_u32(
                                out,
                                checked_u32(
                                    key.len(),
                                    format!(
                                        "shape property key length at origin {} slot {}",
                                        arena.origin_id, index
                                    ),
                                )?,
                            );
                            out.extend_from_slice(key.as_bytes());
                            push_u16(out, *value);
                        }
                    }
                    CellPayload::Object(_) => {
                        return Err(CheckpointError::UnsupportedObjectCell {
                            origin_id: arena.origin_id,
                            slot: index as u32,
                        });
                    }
                }
            }
        }
    }
    push_u32(
        out,
        checked_u32(
            arena.root_keys().len(),
            format!("root count at origin {}", arena.origin_id),
        )?,
    );
    for key in arena.root_keys() {
        push_u32(out, key.slot);
        push_u32(out, key.version);
    }
    push_u32(
        out,
        checked_u32(
            arena.stack_root_keys().len(),
            format!("stack root count at origin {}", arena.origin_id),
        )?,
    );
    for key in arena.stack_root_keys() {
        push_u32(out, key.slot);
        push_u32(out, key.version);
    }
    Ok(())
}

/// Restore a heap from checkpoint bytes. The result preserves
/// slot indices, versions, roots, and accounted bytes; anything
/// structurally wrong is a `CheckpointError`, not a partial heap.
pub fn restore_heap(bytes: &[u8]) -> Result<VortexHeap, CheckpointError> {
    let mut reader = Reader { bytes, pos: 0 };
    if reader.take(MAGIC.len())? != MAGIC.as_slice() {
        return Err(CheckpointError::BadMagic);
    }
    let arena_count = reader.u32()?;
    let next_origin = reader.u32()?;
    if next_origin == 0 {
        return Err(CheckpointError::Corrupt(
            "next origin id is zero".to_string(),
        ));
    }
    // The stored next origin id is a u16 in the heap; a value above
    // that range must be rejected, never truncated (truncation
    // could hand out origin 0 or collide with a restored arena).
    let next_origin_u16 = u16::try_from(next_origin).map_err(|_| {
        CheckpointError::Corrupt(format!("next origin id {next_origin} exceeds u16 range"))
    })?;
    // Each arena record is at least 18 bytes (origin id, accounted
    // bytes, slot count, and the two root counts, with no slots or
    // roots); refuse a count the remaining input cannot contain
    // before looping over it.
    let remaining = reader.bytes.len() - reader.pos;
    if arena_count as usize > remaining / 18 {
        return Err(CheckpointError::Corrupt(format!(
            "arena count {arena_count} exceeds remaining checkpoint bytes"
        )));
    }

    let mut arenas: HashMap<u16, OriginArena> = HashMap::new();
    let mut interned: Option<OriginArena> = None;
    let mut highest_origin: u16 = 0;
    for _ in 0..arena_count {
        let arena = restore_arena(&mut reader)?;
        let origin_id = arena.origin_id;
        if origin_id > highest_origin {
            highest_origin = origin_id;
        }
        if origin_id == 0 {
            if interned.is_some() {
                return Err(CheckpointError::Corrupt(
                    "duplicate interned arena".to_string(),
                ));
            }
            interned = Some(arena);
        } else if arenas.insert(origin_id, arena).is_some() {
            return Err(CheckpointError::Corrupt(format!(
                "duplicate arena for origin {origin_id}"
            )));
        }
    }
    let interned =
        interned.ok_or_else(|| CheckpointError::Corrupt("missing interned arena".to_string()))?;
    if next_origin <= u32::from(highest_origin) {
        return Err(CheckpointError::Corrupt(format!(
            "next origin id {next_origin} does not exceed highest arena origin {highest_origin}"
        )));
    }
    if reader.pos != bytes.len() {
        return Err(CheckpointError::TrailingBytes);
    }
    Ok(VortexHeap::from_parts(arenas, interned, next_origin_u16))
}

fn restore_arena(reader: &mut Reader<'_>) -> Result<OriginArena, CheckpointError> {
    let origin_id = reader.u16()?;
    let stored_live_bytes = reader.u32()? as usize;
    let slot_count = reader.u32()? as usize;
    // Each slot record is at least 5 bytes (version plus present
    // flag); refuse counts the input cannot possibly contain
    // before allocating for them.
    let remaining = reader.bytes.len() - reader.pos;
    if slot_count > remaining / 5 {
        return Err(CheckpointError::Corrupt(format!(
            "slot count {slot_count} exceeds remaining checkpoint bytes at origin {origin_id}"
        )));
    }

    let mut slots: Vec<Option<TaggedCell>> = Vec::with_capacity(slot_count);
    let mut versions: Vec<u32> = Vec::with_capacity(slot_count);
    for _ in 0..slot_count {
        versions.push(reader.u32()?);
        match reader.u8()? {
            0 => slots.push(None),
            1 => {
                let cell = match reader.u8()? {
                    TAG_STRING => {
                        let len = reader.u32()? as usize;
                        // String cell sizes are u16 (and equal the
                        // payload length on write); a longer payload
                        // cannot be restored faithfully.
                        if len > u16::MAX as usize {
                            return Err(CheckpointError::Corrupt(format!(
                                "string length {len} exceeds u16 cell size range at origin {origin_id}"
                            )));
                        }
                        let raw = reader.take(len)?;
                        let text = std::str::from_utf8(raw)?;
                        TaggedCell::string(text.to_string(), origin_id)
                    }
                    TAG_SHAPE => {
                        let size = reader.u16()?;
                        let next_slot = reader.u16()?;
                        let prop_count = reader.u32()? as usize;
                        // Each property record is at least 6 bytes
                        // (u32 key length plus u16 value; the key
                        // may be empty); refuse counts the remaining
                        // input cannot contain before allocating the
                        // property map for them.
                        let remaining = reader.bytes.len() - reader.pos;
                        if prop_count > remaining / 6 {
                            return Err(CheckpointError::Corrupt(format!(
                                "shape property count {prop_count} exceeds remaining checkpoint bytes at origin {origin_id}"
                            )));
                        }
                        let mut properties: HashMap<String, u16> =
                            HashMap::with_capacity(prop_count);
                        for _ in 0..prop_count {
                            let key_len = reader.u32()? as usize;
                            let key = std::str::from_utf8(reader.take(key_len)?)?.to_string();
                            let value = reader.u16()?;
                            if properties.insert(key.clone(), value).is_some() {
                                return Err(CheckpointError::Corrupt(format!(
                                    "duplicate shape property {key} at origin {origin_id}"
                                )));
                            }
                        }
                        TaggedCell {
                            header: CellHeader::new(CellType::Shape, origin_id),
                            size,
                            payload: CellPayload::Shape(Shape {
                                properties,
                                next_slot,
                            }),
                        }
                    }
                    other => {
                        return Err(CheckpointError::Corrupt(format!(
                            "unknown cell type tag {other} at origin {origin_id}"
                        )));
                    }
                };
                slots.push(Some(cell));
            }
            other => {
                return Err(CheckpointError::Corrupt(format!(
                    "invalid present flag {other} at origin {origin_id}"
                )));
            }
        }
    }

    let live_bytes: usize = slots.iter().flatten().map(|cell| cell.size as usize).sum();
    if live_bytes != stored_live_bytes {
        return Err(CheckpointError::Corrupt(format!(
            "accounted live bytes mismatch at origin {origin_id}: stored {stored_live_bytes}, recomputed {live_bytes}"
        )));
    }

    let roots = restore_roots(reader, &slots, &versions, origin_id, "root")?;
    let stack_roots = restore_roots(reader, &slots, &versions, origin_id, "stack root")?;
    Ok(OriginArena::restore(
        origin_id,
        slots,
        versions,
        roots,
        stack_roots,
    ))
}

fn restore_roots(
    reader: &mut Reader<'_>,
    slots: &[Option<TaggedCell>],
    versions: &[u32],
    origin_id: u16,
    kind: &str,
) -> Result<Vec<GcKey>, CheckpointError> {
    let count = reader.u32()? as usize;
    // Each root record is 8 bytes (slot plus version); refuse
    // counts the remaining input cannot contain before allocating
    // the root vector for them.
    let remaining = reader.bytes.len() - reader.pos;
    if count > remaining / 8 {
        return Err(CheckpointError::Corrupt(format!(
            "{kind} count {count} exceeds remaining checkpoint bytes at origin {origin_id}"
        )));
    }
    let mut roots: Vec<GcKey> = Vec::with_capacity(count);
    for _ in 0..count {
        let slot = reader.u32()?;
        let version = reader.u32()?;
        let valid = (slot as usize) < slots.len()
            && slots[slot as usize].is_some()
            && versions[slot as usize] == version;
        if !valid {
            return Err(CheckpointError::Corrupt(format!(
                "{kind} key (slot {slot}, version {version}) does not resolve at origin {origin_id}"
            )));
        }
        roots.push(GcKey::new(slot, version, origin_id));
    }
    Ok(roots)
}

fn push_u8(out: &mut Vec<u8>, value: u8) {
    out.push(value);
}

/// Convert a length or count to its serialised `u32` form,
/// rejecting values the format cannot represent rather than
/// truncating them.
fn checked_u32(value: usize, what: String) -> Result<u32, CheckpointError> {
    u32::try_from(value).map_err(|_| {
        CheckpointError::Corrupt(format!("{what} ({value}) exceeds checkpoint u32 range"))
    })
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Bounds-checked little-endian cursor. Every read past the end
/// is `Truncated`; there is no partial-record success path.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8], CheckpointError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(CheckpointError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(CheckpointError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, CheckpointError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, CheckpointError> {
        let raw = self.take(2)?;
        Ok(u16::from_le_bytes([raw[0], raw[1]]))
    }

    fn u32(&mut self) -> Result<u32, CheckpointError> {
        let raw = self.take(4)?;
        Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc::header::CellType;
    use std::collections::HashMap as StdHashMap;

    fn shape_cell(origin_id: u16) -> TaggedCell {
        let mut properties: StdHashMap<String, u16> = StdHashMap::new();
        properties.insert("width".to_string(), 0);
        properties.insert("title".to_string(), 1);
        let size: usize = properties.keys().map(|key| key.len() + 2).sum();
        TaggedCell {
            header: CellHeader::new(CellType::Shape, origin_id),
            size: size as u16,
            payload: CellPayload::Shape(Shape {
                properties,
                next_slot: 2,
            }),
        }
    }

    fn sample_heap() -> (VortexHeap, GcKey, GcKey) {
        let mut heap = VortexHeap::new();
        let a = heap.new_origin();
        let b = heap.new_origin();
        let key_a = heap.alloc_in(a, TaggedCell::string("rooted".into(), a));
        let _swept = heap.alloc_in(a, TaggedCell::string("garbage".into(), a));
        let key_b = heap.alloc_in(b, shape_cell(b));
        heap.arena(a).add_root(key_a);
        heap.arena(b).add_root(key_b);
        heap.collect_origin(a);
        (heap, key_a, key_b)
    }

    /// Hand-crafted checkpoint header: magic, arena count, and
    /// next origin id.
    fn crafted_header(arena_count: u32, next_origin: u32) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(MAGIC);
        push_u32(&mut out, arena_count);
        push_u32(&mut out, next_origin);
        out
    }

    /// Hand-crafted arena prefix: origin id, stored live bytes,
    /// and slot count.
    fn crafted_arena_prefix(out: &mut Vec<u8>, origin_id: u16, live_bytes: u32, slot_count: u32) {
        push_u16(out, origin_id);
        push_u32(out, live_bytes);
        push_u32(out, slot_count);
    }

    /// Append one `(slot, version)` root list.
    fn push_roots(out: &mut Vec<u8>, roots: &[(u32, u32)]) {
        push_u32(out, roots.len() as u32);
        for &(slot, version) in roots {
            push_u32(out, slot);
            push_u32(out, version);
        }
    }

    /// A one-arena (interned only) checkpoint holding a single
    /// "hi" string cell at slot 0, version 1, with the given
    /// stored live bytes and root lists.
    fn single_string_checkpoint(
        stored_live_bytes: u32,
        roots: &[(u32, u32)],
        stack_roots: &[(u32, u32)],
    ) -> Vec<u8> {
        let mut out = crafted_header(1, 1);
        crafted_arena_prefix(&mut out, 0, stored_live_bytes, 1);
        push_u32(&mut out, 1);
        push_u8(&mut out, 1);
        push_u8(&mut out, TAG_STRING);
        push_u32(&mut out, 2);
        out.extend_from_slice(b"hi");
        push_roots(&mut out, roots);
        push_roots(&mut out, stack_roots);
        out
    }

    /// Assert restore rejects `bytes` as corrupt with a message
    /// containing `needle`.
    fn assert_corrupt(bytes: &[u8], needle: &str) {
        match restore_heap(bytes) {
            Err(CheckpointError::Corrupt(message)) => {
                assert!(
                    message.contains(needle),
                    "expected corrupt message containing {needle:?}, got {message:?}"
                );
            }
            other => panic!("expected Corrupt containing {needle:?}, got {other:?}"),
        }
    }

    #[test]
    fn round_trip_preserves_cells_roots_and_accounting() {
        let (heap, key_a, key_b) = sample_heap();
        let bytes = serialise_heap(&heap).unwrap();
        let restored = restore_heap(&bytes).unwrap();

        assert_eq!(restored.origin_count(), heap.origin_count());
        assert_eq!(restored.total_live_bytes(), heap.total_live_bytes());
        assert_eq!(restored.traced_payload_bytes(), heap.traced_payload_bytes());
        match restored.get(key_a).map(|c| &c.payload) {
            Some(CellPayload::String(text)) => assert_eq!(text, "rooted"),
            other => panic!("expected rooted string after restore, got {other:?}"),
        }
        match restored.get(key_b).map(|c| &c.payload) {
            Some(CellPayload::Shape(shape)) => {
                assert_eq!(shape.properties.get("width"), Some(&0));
                assert_eq!(shape.properties.get("title"), Some(&1));
                assert_eq!(shape.next_slot, 2);
            }
            other => panic!("expected shape after restore, got {other:?}"),
        }
        // Roots survived: collecting the restored heap sweeps nothing.
        let mut restored = restored;
        assert_eq!(restored.collect_all().swept, 0);
    }

    #[test]
    fn serialisation_is_deterministic() {
        let (heap, _, _) = sample_heap();
        let first = serialise_heap(&heap).unwrap();
        let second = serialise_heap(&heap).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn object_cells_are_rejected_on_write() {
        let mut heap = VortexHeap::new();
        let id = heap.new_origin();
        let object = crate::value::object::JsObject::new("Object");
        let _ = heap.alloc_in(id, TaggedCell::object(object, id));
        match serialise_heap(&heap) {
            Err(CheckpointError::UnsupportedObjectCell { origin_id, slot }) => {
                assert_eq!(origin_id, id);
                assert_eq!(slot, 0);
            }
            other => panic!("expected UnsupportedObjectCell, got {other:?}"),
        }
    }

    #[test]
    fn bad_magic_and_truncation_are_rejected() {
        let (heap, _, _) = sample_heap();
        let mut bytes = serialise_heap(&heap).unwrap();
        bytes[0] = b'X';
        assert!(matches!(
            restore_heap(&bytes),
            Err(CheckpointError::BadMagic)
        ));

        let good = serialise_heap(&heap).unwrap();
        let truncated = &good[..good.len() - 3];
        assert!(matches!(
            restore_heap(truncated),
            Err(CheckpointError::Truncated)
        ));
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let (heap, _, _) = sample_heap();
        let mut bytes = serialise_heap(&heap).unwrap();
        bytes.push(0);
        assert!(matches!(
            restore_heap(&bytes),
            Err(CheckpointError::TrailingBytes)
        ));
    }

    #[test]
    fn huge_prop_count_is_rejected_without_allocating() {
        // One shape slot claiming u32::MAX properties in a tiny
        // input: the count must be refused against the remaining
        // bytes before the property map is sized by it. On the
        // pre-fix code this attempted the allocation and aborted
        // the process instead of returning an error.
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, 1);
        push_u32(&mut bytes, 1);
        push_u8(&mut bytes, 1);
        push_u8(&mut bytes, TAG_SHAPE);
        push_u16(&mut bytes, 0);
        push_u16(&mut bytes, 0);
        push_u32(&mut bytes, u32::MAX);
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert_corrupt(&bytes, "shape property count");
    }

    #[test]
    fn huge_root_counts_are_rejected_without_allocating() {
        // Root count claiming u32::MAX, then the stack-root twin:
        // both must be refused before the root vector is sized.
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, 0);
        push_u32(&mut bytes, u32::MAX);
        push_u32(&mut bytes, 0);
        assert_corrupt(&bytes, "root count");

        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, 0);
        push_roots(&mut bytes, &[]);
        push_u32(&mut bytes, u32::MAX);
        assert_corrupt(&bytes, "stack root count");
    }

    #[test]
    fn huge_arena_and_slot_counts_are_rejected_without_allocating() {
        // Arena count claiming u32::MAX with no arena bytes left.
        let bytes = crafted_header(u32::MAX, 1);
        assert_corrupt(&bytes, "arena count");

        // Slot count claiming u32::MAX with no slot bytes left.
        // The trailing root counts keep the input long enough to
        // pass the arena-count guard, so the slot-count guard is
        // the one that fires.
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, u32::MAX);
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert_corrupt(&bytes, "slot count");
    }

    #[test]
    fn next_origin_above_u16_max_is_rejected() {
        // 65_536 truncated to u16 as 0 on the pre-fix code, which
        // restored a silently corrupt heap; it must now be an
        // error. The largest valid value still restores.
        let mut bytes = crafted_header(1, 65_536);
        crafted_arena_prefix(&mut bytes, 0, 0, 0);
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert_corrupt(&bytes, "exceeds u16 range");

        let mut bytes = crafted_header(1, u32::from(u16::MAX));
        crafted_arena_prefix(&mut bytes, 0, 0, 0);
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert!(restore_heap(&bytes).is_ok());
    }

    #[test]
    fn oversized_string_length_is_rejected() {
        // A string payload longer than the u16 cell size cannot
        // be restored faithfully; the length is refused before
        // any payload bytes are read.
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, 1);
        push_u32(&mut bytes, 1);
        push_u8(&mut bytes, 1);
        push_u8(&mut bytes, TAG_STRING);
        push_u32(&mut bytes, u32::from(u16::MAX) + 1);
        assert_corrupt(&bytes, "exceeds u16 cell size range");
    }

    #[test]
    fn unknown_cell_type_tag_is_rejected() {
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, 1);
        push_u32(&mut bytes, 1);
        push_u8(&mut bytes, 1);
        push_u8(&mut bytes, 99);
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert_corrupt(&bytes, "unknown cell type tag 99");
    }

    #[test]
    fn invalid_present_flag_is_rejected() {
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 0, 1);
        push_u32(&mut bytes, 1);
        push_u8(&mut bytes, 2);
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert_corrupt(&bytes, "invalid present flag 2");
    }

    #[test]
    fn duplicate_shape_property_is_rejected() {
        let mut bytes = crafted_header(1, 1);
        crafted_arena_prefix(&mut bytes, 0, 6, 1);
        push_u32(&mut bytes, 1);
        push_u8(&mut bytes, 1);
        push_u8(&mut bytes, TAG_SHAPE);
        push_u16(&mut bytes, 6);
        push_u16(&mut bytes, 0);
        push_u32(&mut bytes, 2);
        for value in [0_u16, 1_u16] {
            push_u32(&mut bytes, 1);
            bytes.extend_from_slice(b"a");
            push_u16(&mut bytes, value);
        }
        push_roots(&mut bytes, &[]);
        push_roots(&mut bytes, &[]);
        assert_corrupt(&bytes, "duplicate shape property a");
    }

    #[test]
    fn live_byte_mismatch_is_rejected() {
        // Stored accounted bytes (999) disagree with the single
        // 2-byte string cell actually present.
        let bytes = single_string_checkpoint(999, &[], &[]);
        assert_corrupt(&bytes, "accounted live bytes mismatch");
    }

    #[test]
    fn unresolvable_root_keys_are_rejected() {
        // Slot out of range, then wrong version, then the same
        // for a stack root.
        let bytes = single_string_checkpoint(2, &[(9, 1)], &[]);
        assert_corrupt(&bytes, "root key (slot 9, version 1) does not resolve");

        let bytes = single_string_checkpoint(2, &[(0, 99)], &[]);
        assert_corrupt(&bytes, "root key (slot 0, version 99) does not resolve");

        let bytes = single_string_checkpoint(2, &[], &[(9, 1)]);
        assert_corrupt(
            &bytes,
            "stack root key (slot 9, version 1) does not resolve",
        );
    }

    #[test]
    fn free_payload_in_occupied_slot_is_rejected_on_write() {
        let mut heap = VortexHeap::new();
        let id = heap.new_origin();
        let free_cell = TaggedCell {
            header: CellHeader::new(CellType::Free, id),
            size: 0,
            payload: CellPayload::Free,
        };
        let _ = heap.alloc_in(id, free_cell);
        match serialise_heap(&heap) {
            Err(CheckpointError::Corrupt(message)) => {
                assert!(
                    message.contains("free payload in occupied slot"),
                    "unexpected corrupt message: {message}"
                );
            }
            other => panic!("expected Corrupt for free payload, got {other:?}"),
        }
    }

    #[test]
    fn map_arena_at_origin_zero_is_rejected_on_write() {
        // Allocating through the arena map at origin 0 would
        // serialise two origin-0 arenas; the write must fail
        // instead of producing a snapshot restore would reject.
        let mut heap = VortexHeap::new();
        let _ = heap.alloc_in(0, TaggedCell::string("hi".into(), 0));
        match serialise_heap(&heap) {
            Err(CheckpointError::Corrupt(message)) => {
                assert!(
                    message.contains("origin 0 arena colliding"),
                    "unexpected corrupt message: {message}"
                );
            }
            other => panic!("expected Corrupt for origin 0 map arena, got {other:?}"),
        }
    }
}
