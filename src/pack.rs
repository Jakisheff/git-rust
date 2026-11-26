//! Read-only packfile support (idx v2 + pack v2, ofs/ref deltas).

use crate::error::{err, Result};
use crate::id::ObjectId;
use crate::object::{Object, ObjectKind};
use crate::odb::Odb;
use flate2::read::ZlibDecoder;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const OBJ_COMMIT: u8 = 1;
const OBJ_TREE: u8 = 2;
const OBJ_BLOB: u8 = 3;
const OBJ_TAG: u8 = 4;
const OBJ_OFS_DELTA: u8 = 6;
const OBJ_REF_DELTA: u8 = 7;

#[derive(Clone, Copy, Debug)]
pub struct PackIdxEntry {
    pub id: ObjectId,
    pub offset: u64,
}

pub struct PackFile {
    pub pack_path: PathBuf,
    /// Sorted by id (idx v2 layout guarantees this).
    pub entries: Vec<PackIdxEntry>,
}

pub fn find_packs(odb: &Odb) -> Result<Vec<PackFile>> {
    let dir = odb.dir.join("pack");
    let mut out = Vec::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    for e in fs::read_dir(&dir)? {
        let e = e?;
        let p = e.path();
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        if name.ends_with(".idx") {
            let pack_path = p.with_extension("pack");
            if pack_path.is_file() {
                out.push(PackFile {
                    pack_path,
                    entries: parse_idx(&p)?,
                });
            }
        }
    }
    Ok(out)
}

impl PackFile {
    pub fn find(&self, id: &ObjectId) -> Option<u64> {
        self.entries
            .binary_search_by(|e| e.id.cmp(id))
            .ok()
            .map(|i| self.entries[i].offset)
    }
}

fn parse_idx(path: &Path) -> Result<Vec<PackIdxEntry>> {
    let data = fs::read(path)?;
    if data.len() < 8 + 1024 + 40 {
        return err("idx too small");
    }
    if data[0..4] != [0xff, 0x74, 0x4f, 0x63] {
        // \377tOc
        return err("bad idx magic");
    }
    let version = be32(&data, 4);
    if version != 2 {
        return err(format!("unsupported idx version {}", version));
    }
    let n = be32(&data, 8 + 255 * 4) as usize;
    let ids_start = 8 + 1024;
    let crc_start = ids_start + 20 * n;
    let off_start = crc_start + 4 * n;
    let large_start = off_start + 4 * n;
    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let mut id = [0u8; 20];
        let s = ids_start + 20 * i;
        if s + 20 > data.len() {
            return err("idx truncated (ids)");
        }
        id.copy_from_slice(&data[s..s + 20]);
        let o = off_start + 4 * i;
        if o + 4 > data.len() {
            return err("idx truncated (offsets)");
        }
        let mut off = be32(&data, o) as u64;
        if off & 0x8000_0000 != 0 {
            let li = (off & 0x7fff_ffff) as usize;
            let l = large_start + 8 * li;
            if l + 8 > data.len() {
                return err("idx truncated (large offsets)");
            }
            off = be64(&data, l);
        }
        entries.push(PackIdxEntry {
            id: ObjectId(id),
            offset: off,
        });
    }
    Ok(entries)
}

fn be32(d: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(d[at..at + 4].try_into().unwrap())
}

fn be64(d: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(d[at..at + 8].try_into().unwrap())
}

/// Read the object at `offset` in the pack, resolving delta chains.
pub fn read_object(odb: &Odb, pack: &PackFile, offset: u64) -> Result<Object> {
    let data = fs::read(&pack.pack_path)?;
    let (kind, body) = read_raw(odb, pack, &data, offset, 0)?;
    let mut enc = format!("{} {}\0", kind.as_str(), body.len()).into_bytes();
    enc.extend_from_slice(&body);
    Object::from_encoded(&enc)
}

fn read_raw(
    odb: &Odb,
    pack: &PackFile,
    data: &[u8],
    offset: u64,
    depth: u32,
) -> Result<(ObjectKind, Vec<u8>)> {
    if depth > 50 {
        return err("delta chain too deep");
    }
    let mut p = offset as usize;
    if p >= data.len() {
        return err("pack offset out of range");
    }
    let b0 = data[p];
    p += 1;
    let ty = (b0 >> 4) & 7;
    let mut size = (b0 & 15) as u64;
    let mut shift = 4u32;
    while data[p - 1] & 0x80 != 0 {
        if p >= data.len() {
            return err("pack header truncated");
        }
        size |= ((data[p] & 0x7f) as u64) << shift;
        shift += 7;
        p += 1;
    }
    match ty {
        OBJ_COMMIT | OBJ_TREE | OBJ_BLOB | OBJ_TAG => {
            let kind = match ty {
                OBJ_COMMIT => ObjectKind::Commit,
                OBJ_TREE => ObjectKind::Tree,
                OBJ_BLOB => ObjectKind::Blob,
                _ => ObjectKind::Tag,
            };
            let body = inflate(&data[p..], size)?;
            Ok((kind, body))
        }
        OBJ_OFS_DELTA => {
            let mut c = data[p];
            p += 1;
            let mut base_rel = (c & 0x7f) as u64;
            while c & 0x80 != 0 {
                c = data[p];
                p += 1;
                base_rel = ((base_rel + 1) << 7) | (c & 0x7f) as u64;
            }
            if base_rel > offset {
                return err("ofs delta points before pack start");
            }
            let base_off = offset - base_rel;
            let (kind, base) = read_raw(odb, pack, data, base_off, depth + 1)?;
            let delta = inflate(&data[p..], size)?;
            let body = apply_delta(&base, &delta)?;
            Ok((kind, body))
        }
        OBJ_REF_DELTA => {
            if p + 20 > data.len() {
                return err("ref delta truncated");
            }
            let mut base_id = [0u8; 20];
            base_id.copy_from_slice(&data[p..p + 20]);
            p += 20;
            let base_id = ObjectId(base_id);
            let base = if let Some(off) = pack.find(&base_id) {
                let (kind, body) = read_raw(odb, pack, data, off, depth + 1)?;
                (kind, body)
            } else {
                let obj = odb.read(&base_id)?;
                (obj.kind(), obj.body())
            };
            let delta = inflate(&data[p..], size)?;
            let body = apply_delta(&base.1, &delta)?;
            Ok((base.0, body))
        }
        _ => err(format!("bad pack object type {}", ty)),
    }
}

/// Inflate a zlib stream starting at `from`, expecting `size` bytes.
fn inflate(from: &[u8], size: u64) -> Result<Vec<u8>> {
    let mut d = ZlibDecoder::new(from);
    let mut out = Vec::new();
    d.read_to_end(&mut out)?;
    if out.len() as u64 != size {
        return err("pack object: inflated size mismatch");
    }
    Ok(out)
}

fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0usize;
    let _src_size = read_size_varint(delta, &mut pos)?;
    let dst_size = read_size_varint(delta, &mut pos)? as usize;
    let mut out = Vec::with_capacity(dst_size);
    while pos < delta.len() {
        let op = delta[pos];
        pos += 1;
        if op & 0x80 != 0 {
            let mut offset = 0u64;
            let mut size = 0u64;
            if op & 0x01 != 0 {
                offset |= delta[pos] as u64;
                pos += 1;
            }
            if op & 0x02 != 0 {
                offset |= (delta[pos] as u64) << 8;
                pos += 1;
            }
            if op & 0x04 != 0 {
                offset |= (delta[pos] as u64) << 16;
                pos += 1;
            }
            if op & 0x08 != 0 {
                offset |= (delta[pos] as u64) << 24;
                pos += 1;
            }
            if op & 0x10 != 0 {
                size |= delta[pos] as u64;
                pos += 1;
            }
            if op & 0x20 != 0 {
                size |= (delta[pos] as u64) << 8;
                pos += 1;
            }
            if op & 0x40 != 0 {
                size |= (delta[pos] as u64) << 16;
                pos += 1;
            }
            if size == 0 {
                size = 0x10000;
            }
            let o = offset as usize;
            let s = size as usize;
            if o.saturating_add(s) > base.len() {
                return err("delta copy out of range");
            }
            out.extend_from_slice(&base[o..o + s]);
        } else if op != 0 {
            let end = pos + op as usize;
            if end > delta.len() {
                return err("delta literal out of range");
            }
            out.extend_from_slice(&delta[pos..end]);
            pos = end;
        } else {
            return err("delta opcode 0 is invalid");
        }
    }
    if out.len() != dst_size {
        return err("delta result size mismatch");
    }
    Ok(out)
}

fn read_size_varint(d: &[u8], pos: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= d.len() {
            return err("delta varint truncated");
        }
        let b = d[*pos];
        *pos += 1;
        v |= ((b & 0x7f) as u64) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_literal_only() {
        // src size 0, dst size 5, insert "hello"
        let delta = [0x00, 0x05, 0x05, b'h', b'e', b'l', b'l', b'o'];
        let out = apply_delta(b"", &delta).unwrap();
        assert_eq!(out, b"hello");
    }

    #[test]
    fn delta_copy_and_insert() {
        let base = b"hello world";
        // src size 11, dst size 7
        // op 0x90: copy, no offset bytes, one size byte (0x05) -> "hello"
        // then insert 2 literal bytes "!!"
        let delta = [0x0b, 0x07, 0x90, 0x05, 0x02, b'!', b'!'];
        let out = apply_delta(base, &delta).unwrap();
        assert_eq!(out, b"hello!!");
    }
}
