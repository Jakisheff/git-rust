//! The git index (staging area), version 2 binary format, stages included.

use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use sha1::{Digest, Sha1};
use std::fs;
use std::path::Path;

pub const MODE_REGULAR: u32 = 0o100644;
pub const MODE_EXECUTABLE: u32 = 0o100755;
pub const MODE_SYMLINK: u32 = 0o120000;
pub const MODE_GITLINK: u32 = 0o160000;
pub const MODE_DIR: u32 = 0o40000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub ctime_s: u32,
    pub ctime_ns: u32,
    pub mtime_s: u32,
    pub mtime_ns: u32,
    pub dev: u32,
    pub ino: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
    pub id: ObjectId,
    pub stage: u16,
    pub path: Vec<u8>,
}

impl IndexEntry {
    /// Build an entry from the current filesystem state of a tracked path.
    pub fn from_fs(workdir: &Path, path: &[u8], id: ObjectId) -> Result<IndexEntry> {
        let rel = String::from_utf8(path.to_vec())
            .map_err(|_| Error::msg("index: non-utf8 path is not supported"))?;
        let abs = workdir.join(&rel);
        let md = fs::symlink_metadata(&abs)?;
        let mode;
        let size;
        let (ctime_s, ctime_ns, mtime_s, mtime_ns, dev, ino, uid, gid);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ctime_s = md.ctime() as u32;
            ctime_ns = md.ctime_nsec() as u32;
            mtime_s = md.mtime() as u32;
            mtime_ns = md.mtime_nsec() as u32;
            dev = md.dev() as u32;
            ino = md.ino() as u32;
            uid = md.uid();
            gid = md.gid();
            if md.file_type().is_symlink() {
                mode = MODE_SYMLINK;
                let target = fs::read_link(&abs)?;
                size = target.as_os_str().len() as u32;
            } else {
                use std::os::unix::fs::PermissionsExt;
                let exec = md.permissions().mode() & 0o111 != 0;
                mode = if exec { MODE_EXECUTABLE } else { MODE_REGULAR };
                size = md.len() as u32;
            }
        }
        #[cfg(not(unix))]
        {
            mode = MODE_REGULAR;
            size = md.len() as u32;
            ctime_s = 0;
            ctime_ns = 0;
            mtime_s = 0;
            mtime_ns = 0;
            dev = 0;
            ino = 0;
            uid = 0;
            gid = 0;
        }
        Ok(IndexEntry {
            ctime_s,
            ctime_ns,
            mtime_s,
            mtime_ns,
            dev,
            ino,
            mode,
            uid,
            gid,
            size,
            id,
            stage: 0,
            path: path.to_vec(),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub entries: Vec<IndexEntry>,
}

impl Index {
    pub fn read(gitdir: &Path) -> Result<Index> {
        let path = gitdir.join("index");
        if !path.is_file() {
            return Ok(Index::default());
        }
        let data = fs::read(&path)?;
        Index::from_bytes(&data)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Index> {
        if data.len() < 12 + 20 {
            return err("index: file too small");
        }
        let body = &data[..data.len() - 20];
        let trailer = &data[data.len() - 20..];
        let digest = Sha1::digest(body);
        if digest[..] != *trailer {
            return err("index: checksum mismatch");
        }
        if &body[0..4] != b"DIRC" {
            return err("index: bad signature");
        }
        let version = u32::from_be_bytes(body[4..8].try_into().unwrap());
        if version != 2 {
            return err(format!("index: unsupported version {}", version));
        }
        let count = u32::from_be_bytes(body[8..12].try_into().unwrap()) as usize;
        let mut entries = Vec::with_capacity(count);
        let mut pos = 12usize;
        for _ in 0..count {
            let entry_start = pos;
            if pos + 62 > body.len() {
                return err("index: truncated entry");
            }
            let f = &body[pos..pos + 62];
            let ctime_s = u32::from_be_bytes(f[0..4].try_into().unwrap());
            let ctime_ns = u32::from_be_bytes(f[4..8].try_into().unwrap());
            let mtime_s = u32::from_be_bytes(f[8..12].try_into().unwrap());
            let mtime_ns = u32::from_be_bytes(f[12..16].try_into().unwrap());
            let dev = u32::from_be_bytes(f[16..20].try_into().unwrap());
            let ino = u32::from_be_bytes(f[20..24].try_into().unwrap());
            let mode = u32::from_be_bytes(f[24..28].try_into().unwrap());
            let uid = u32::from_be_bytes(f[28..32].try_into().unwrap());
            let gid = u32::from_be_bytes(f[32..36].try_into().unwrap());
            let size = u32::from_be_bytes(f[36..40].try_into().unwrap());
            let mut id = [0u8; 20];
            id.copy_from_slice(&f[40..60]);
            let flags = u16::from_be_bytes(f[60..62].try_into().unwrap());
            pos += 62;
            let stage = (flags >> 12) & 0x3;
            let namelen = (flags & 0xFFF) as usize;
            let name: Vec<u8> = if namelen < 0xFFF {
                if pos + namelen > body.len() {
                    return err("index: truncated name");
                }
                let n = body[pos..pos + namelen].to_vec();
                pos += namelen;
                n
            } else {
                let end = body[pos..]
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or_else(|| Error::msg("index: unterminated name"))?
                    + pos;
                let n = body[pos..end].to_vec();
                pos = end;
                n
            };
            // At least one NUL terminator, then pad the entry to a multiple of 8.
            pos += 1;
            while (pos - entry_start) % 8 != 0 {
                pos += 1;
            }
            entries.push(IndexEntry {
                ctime_s,
                ctime_ns,
                mtime_s,
                mtime_ns,
                dev,
                ino,
                mode,
                uid,
                gid,
                size,
                id: ObjectId(id),
                stage,
                path: name,
            });
        }
        // Anything between entries and the checksum is an extension; ignored.
        Ok(Index { entries })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut sorted = self.entries.clone();
        sorted.sort_by(|a, b| a.path.cmp(&b.path).then(a.stage.cmp(&b.stage)));
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"DIRC");
        out.extend_from_slice(&2u32.to_be_bytes());
        out.extend_from_slice(&(sorted.len() as u32).to_be_bytes());
        for e in &sorted {
            let entry_start = out.len();
            out.extend_from_slice(&e.ctime_s.to_be_bytes());
            out.extend_from_slice(&e.ctime_ns.to_be_bytes());
            out.extend_from_slice(&e.mtime_s.to_be_bytes());
            out.extend_from_slice(&e.mtime_ns.to_be_bytes());
            out.extend_from_slice(&e.dev.to_be_bytes());
            out.extend_from_slice(&e.ino.to_be_bytes());
            out.extend_from_slice(&e.mode.to_be_bytes());
            out.extend_from_slice(&e.uid.to_be_bytes());
            out.extend_from_slice(&e.gid.to_be_bytes());
            out.extend_from_slice(&e.size.to_be_bytes());
            out.extend_from_slice(&e.id.0);
            let namelen = e.path.len().min(0xFFF);
            let flags = (e.stage << 12) | namelen as u16;
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&e.path);
            out.push(0);
            while (out.len() - entry_start) % 8 != 0 {
                out.push(0);
            }
        }
        let digest = Sha1::digest(&out);
        out.extend_from_slice(&digest);
        out
    }

    pub fn write(&self, gitdir: &Path) -> Result<()> {
        crate::util::atomic_write(&gitdir.join("index"), &self.to_bytes())
    }

    /// Stage-0 entry for a path.
    pub fn get(&self, path: &[u8]) -> Option<&IndexEntry> {
        self.get_stage(path, 0)
    }

    pub fn get_stage(&self, path: &[u8], stage: u16) -> Option<&IndexEntry> {
        self.entries
            .iter()
            .find(|e| e.path == path && e.stage == stage)
    }

    /// Insert or replace the entry for a path at the entry's stage,
    /// clearing any other stages of that path when inserting at stage 0.
    pub fn set(&mut self, entry: IndexEntry) {
        if entry.stage == 0 {
            self.entries.retain(|e| e.path != entry.path);
        } else {
            self.entries
                .retain(|e| !(e.path == entry.path && e.stage == entry.stage));
        }
        self.entries.push(entry);
    }

    /// Remove all stages of a path; returns true if anything was removed.
    pub fn remove_path(&mut self, path: &[u8]) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.path != path);
        before != self.entries.len()
    }

    /// Resolve a conflicted path to stage 0 with the given blob.
    pub fn resolve_conflict(&mut self, path: &[u8], entry: IndexEntry) {
        self.entries.retain(|e| e.path != path);
        let mut entry = entry;
        entry.stage = 0;
        self.entries.push(entry);
    }

    pub fn has_conflicts(&self) -> bool {
        self.entries.iter().any(|e| e.stage != 0)
    }

    /// Unique paths that have entries at nonzero stages.
    pub fn conflict_paths(&self) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = self
            .entries
            .iter()
            .filter(|e| e.stage != 0)
            .map(|e| e.path.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Paths at stage 0.
    pub fn tracked_paths(&self) -> Vec<&[u8]> {
        self.entries
            .iter()
            .filter(|e| e.stage == 0)
            .map(|e| e.path.as_slice())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, stage: u16) -> IndexEntry {
        IndexEntry {
            ctime_s: 1,
            ctime_ns: 2,
            mtime_s: 3,
            mtime_ns: 4,
            dev: 5,
            ino: 6,
            mode: MODE_REGULAR,
            uid: 7,
            gid: 8,
            size: 9,
            id: ObjectId::from_hex("0123456789abcdef0123456789abcdef01234567").unwrap(),
            stage,
            path: path.as_bytes().to_vec(),
        }
    }

    #[test]
    fn roundtrip_and_alignment() {
        for path in ["a", "hello.sh", &"x".repeat(9), &"y".repeat(15)] {
            let idx = Index {
                entries: vec![entry(path, 0)],
            };
            let bytes = idx.to_bytes();
            let back = Index::from_bytes(&bytes).unwrap();
            assert_eq!(back.entries.len(), 1);
            assert_eq!(back.entries[0].path, path.as_bytes());
            assert_eq!(back.entries[0], idx.entries[0]);
        }
    }

    #[test]
    fn stages_roundtrip() {
        let mut idx = Index::default();
        idx.set(entry("lib/hello.sh", 1));
        idx.set(entry("lib/hello.sh", 2));
        idx.set(entry("lib/hello.sh", 3));
        idx.set(entry("README.md", 0));
        let bytes = idx.to_bytes();
        let back = Index::from_bytes(&bytes).unwrap();
        assert_eq!(back.entries.len(), 4);
        assert!(back.has_conflicts());
        assert_eq!(
            back.conflict_paths(),
            vec![b"lib/hello.sh".to_vec()]
        );
        assert_eq!(back.get_stage(b"lib/hello.sh", 2).unwrap().stage, 2);
    }

    #[test]
    fn checksum_mismatch_rejected() {
        let idx = Index {
            entries: vec![entry("a", 0)],
        };
        let mut bytes = idx.to_bytes();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        assert!(Index::from_bytes(&bytes).is_err());
    }

    #[test]
    fn set_clears_conflict_stages() {
        let mut idx = Index::default();
        idx.set(entry("f", 1));
        idx.set(entry("f", 2));
        idx.set(entry("f", 0));
        assert_eq!(idx.entries.len(), 1);
        assert_eq!(idx.entries[0].stage, 0);
    }
}
