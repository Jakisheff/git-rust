//! Object database: loose objects (zlib), with packfile fallback for reads.

use crate::error::{err, Result};
use crate::id::ObjectId;
use crate::object::{Object, ObjectKind};
use crate::pack::{self, PackFile};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use sha1::{Digest, Sha1};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub struct Odb {
    pub dir: PathBuf,
}

impl Odb {
    pub fn new(gitdir: &Path) -> Odb {
        Odb {
            dir: gitdir.join("objects"),
        }
    }

    /// Write an object as a loose object; returns its id (existing -> no-op).
    pub fn write(&self, obj: &Object) -> Result<ObjectId> {
        let data = obj.encode();
        let id = hash_encoded(&data);
        let hex = id.to_hex();
        let sub = self.dir.join(&hex[..2]);
        let path = sub.join(&hex[2..]);
        if path.exists() {
            return Ok(id);
        }
        fs::create_dir_all(&sub)?;
        let compressed = compress(&data);
        crate::util::atomic_write(&path, &compressed)?;
        Ok(id)
    }

    pub fn exists(&self, id: &ObjectId) -> bool {
        let hex = id.to_hex();
        if self.dir.join(&hex[..2]).join(&hex[2..]).exists() {
            return true;
        }
        self.find_in_packs(id).is_some()
    }

    pub fn read(&self, id: &ObjectId) -> Result<Object> {
        let hex = id.to_hex();
        let loose = self.dir.join(&hex[..2]).join(&hex[2..]);
        if loose.is_file() {
            let raw = fs::read(&loose)?;
            let data = decompress(&raw)?;
            return Object::from_encoded(&data);
        }
        if let Some((pack, offset)) = self.find_in_packs(id) {
            return pack::read_object(self, &pack, offset);
        }
        err(format!("object not found: {}", hex))
    }

    fn find_in_packs(&self, id: &ObjectId) -> Option<(PackFile, u64)> {
        let packs = pack::find_packs(self).unwrap_or_default();
        for p in packs {
            if let Some(off) = p.find(id) {
                return Some((p, off));
            }
        }
        None
    }

    /// All loose object ids (for gc and prefix resolution).
    pub fn loose_ids(&self) -> Result<Vec<ObjectId>> {
        let mut out = Vec::new();
        if !self.dir.is_dir() {
            return Ok(out);
        }
        for entry in fs::read_dir(&self.dir)? {
            let e = entry?;
            let name = e.file_name().to_string_lossy().to_string();
            if name.len() != 2 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            if !e.path().is_dir() {
                continue;
            }
            for f in fs::read_dir(e.path())? {
                let f = f?;
                let fname = f.file_name().to_string_lossy().to_string();
                if fname.len() == 38 && fname.bytes().all(|b| b.is_ascii_hexdigit()) {
                    if let Ok(id) = ObjectId::from_hex(&format!("{}{}", name, fname)) {
                        out.push(id);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Resolve a short (>= 4 chars) hex prefix to a full id.
    pub fn resolve_prefix(&self, prefix: &str) -> Result<ObjectId> {
        if prefix.len() < 4 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return err(format!("not a valid object prefix: {}", prefix));
        }
        let pl = prefix.to_ascii_lowercase();
        let mut found: Option<ObjectId> = None;
        for id in self.loose_ids()? {
            let hex = id.to_hex();
            if hex.starts_with(&pl) {
                if found.is_some() {
                    return err(format!("ambiguous object prefix: {}", prefix));
                }
                found = Some(id);
            }
        }
        if let Some(packs) = pack::find_packs(self).ok() {
            for p in packs {
                for e in &p.entries {
                    if e.id.to_hex().starts_with(&pl) {
                        if found.is_some() && found != Some(e.id) {
                            return err(format!("ambiguous object prefix: {}", prefix));
                        }
                        found = Some(e.id);
                    }
                }
            }
        }
        found.ok_or_else(|| {
            crate::error::Error::Msg(format!("object prefix not found: {}", prefix))
        })
    }
}

/// SHA-1 of "kind size\0" + body.
pub fn hash_data(kind: ObjectKind, body: &[u8]) -> ObjectId {
    let mut h = Sha1::new();
    h.update(format!("{} {}\0", kind.as_str(), body.len()).as_bytes());
    h.update(body);
    let d = h.finalize();
    let mut id = [0u8; 20];
    id.copy_from_slice(&d);
    ObjectId(id)
}

/// SHA-1 of already-encoded object bytes.
pub fn hash_encoded(data: &[u8]) -> ObjectId {
    let mut h = Sha1::new();
    h.update(data);
    let d = h.finalize();
    let mut id = [0u8; 20];
    id.copy_from_slice(&d);
    ObjectId(id)
}

fn compress(data: &[u8]) -> Vec<u8> {
    let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).expect("in-memory zlib write");
    e.finish().expect("in-memory zlib finish")
}

fn decompress(raw: &[u8]) -> Result<Vec<u8>> {
    let mut d = ZlibDecoder::new(raw);
    let mut out = Vec::new();
    d.read_to_end(&mut out)?;
    Ok(out)
}
