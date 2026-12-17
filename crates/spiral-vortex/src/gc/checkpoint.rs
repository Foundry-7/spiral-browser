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
    push_u32(&mut out, arena_refs.len() as u32);
    push_u32(&mut out, u32::from(heap.next_origin_id()));
    for arena in &arena_refs {
        serialise_arena(arena, &mut out)?;
    }
    Ok(out)
}

fn serialise_arena(arena: &OriginArena, out: &mut Vec<u8>) -> Result<(), CheckpointError> {
    push_u16(out, arena.origin_id);
    push_u32(out, arena.live_bytes as u32);
    let slots = arena.slot_cells();
    let versions = arena.slot_versions();
    push_u32(out, slots.len() as u32);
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
                        push_u32(out, text.len() as u32);
                        out.extend_from_slice(text.as_bytes());
                    }
                    CellPayload::Shape(shape) => {
                        push_u8(out, TAG_SHAPE);
                        push_u16(out, cell.size);
                        push_u16(out, shape.next_slot);
                        push_u32(out, shape.properties.len() as u32);
                        let mut entries: Vec<(&String, &u16)> = shape.properties.iter().collect();
                        entries.sort_by(|a, b| a.0.cmp(b.0));
                        for (key, value) in entries {
                            push_u32(out, key.len() as u32);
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
    push_u32(out, arena.root_keys().len() as u32);
    for key in arena.root_keys() {
        push_u32(out, key.slot);
        push_u32(out, key.version);
    }
    push_u32(out, arena.stack_root_keys().len() as u32);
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
    Ok(VortexHeap::from_parts(arenas, interned, next_origin as u16))
}

fn restore_arena(reader: &mut Reader<'_>) -> Result<OriginArena, CheckpointError> {
    let origin_id = reader.u16()?;
    let stored_live_bytes = reader.u32()? as usize;
    let slot_count = reader.u32()? as usize;
    // Each slot record is at least 5 bytes (version plus present
    // flag); refuse counts the input cannot possibly contain
    // before allocating for them.
    let remaining = reader.bytes.len() - reader.pos;
    if slot_count > remaining / 5 + 1 {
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
                        let raw = reader.take(len)?;
                        let text = std::str::from_utf8(raw)?;
                        TaggedCell::string(text.to_string(), origin_id)
                    }
                    TAG_SHAPE => {
                        let size = reader.u16()?;
                        let next_slot = reader.u16()?;
                        let prop_count = reader.u32()? as usize;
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

    let roots = restore_roots(reader, &slots, &versions, origin_id)?;
    let stack_roots = restore_roots(reader, &slots, &versions, origin_id)?;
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
) -> Result<Vec<GcKey>, CheckpointError> {
    let count = reader.u32()? as usize;
    let mut roots: Vec<GcKey> = Vec::with_capacity(count);
    for _ in 0..count {
        let slot = reader.u32()?;
        let version = reader.u32()?;
        let valid = (slot as usize) < slots.len()
            && slots[slot as usize].is_some()
            && versions[slot as usize] == version;
        if !valid {
            return Err(CheckpointError::Corrupt(format!(
                "root key (slot {slot}, version {version}) does not resolve at origin {origin_id}"
            )));
        }
        roots.push(GcKey::new(slot, version, origin_id));
    }
    Ok(roots)
}

fn push_u8(out: &mut Vec<u8>, value: u8) {
    out.push(value);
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
}
