//! Git object model: blob, tree, commit, tag. Encoding and decoding of the
//! canonical object bodies (without the "kind size\0" header).

use crate::error::{err, Error, Result};
use crate::id::ObjectId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    Blob,
    Tree,
    Commit,
    Tag,
}

impl ObjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ObjectKind::Blob => "blob",
            ObjectKind::Tree => "tree",
            ObjectKind::Commit => "commit",
            ObjectKind::Tag => "tag",
        }
    }

    pub fn parse(s: &str) -> Result<ObjectKind> {
        match s {
            "blob" => Ok(ObjectKind::Blob),
            "tree" => Ok(ObjectKind::Tree),
            "commit" => Ok(ObjectKind::Commit),
            "tag" => Ok(ObjectKind::Tag),
            _ => err(format!("unknown object kind: {}", s)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: u32, // 0o100644, 0o100755, 0o120000, 0o40000, 0o160000
    pub name: Vec<u8>,
    pub id: ObjectId,
}

impl TreeEntry {
    pub fn is_dir(&self) -> bool {
        self.mode == 0o40000
    }

    /// Mode as used in tree objects: octal, no leading zero for dirs.
    pub fn mode_str(&self) -> String {
        format!("{:o}", self.mode)
    }
}

/// Tree entries sort by name, directory names as if they had a trailing '/'.
pub fn tree_sort_key(name: &[u8], is_dir: bool) -> Vec<u8> {
    let mut k = name.to_vec();
    if is_dir {
        k.push(b'/');
    }
    k
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub email: String,
    pub time: i64,      // epoch seconds
    pub tz_offset: i32, // minutes east of UTC, e.g. 300 for +0500
}

impl Signature {
    pub fn parse(line: &str) -> Result<Signature> {
        let lt = line.find('<').ok_or_else(|| Error::msg("signature: missing '<'"))?;
        let gt = line.find('>').ok_or_else(|| Error::msg("signature: missing '>'"))?;
        if gt < lt {
            return err("signature: '>' before '<'");
        }
        let name = line[..lt].trim_end().to_string();
        let email = line[lt + 1..gt].to_string();
        let rest = line[gt + 1..].trim();
        let mut it = rest.split_whitespace();
        let time: i64 = it
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::msg("signature: missing timestamp"))?;
        let tz_s = it.next().unwrap_or("+0000");
        let tz = crate::dates::parse_tz(tz_s)?;
        Ok(Signature {
            name,
            email,
            time,
            tz_offset: tz,
        })
    }

    pub fn format(&self) -> String {
        format!(
            "{} <{}> {} {}",
            self.name,
            self.email,
            self.time,
            crate::dates::format_tz(self.tz_offset)
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitObject {
    pub tree: ObjectId,
    pub parents: Vec<ObjectId>,
    pub author: Signature,
    pub committer: Signature,
    pub message: String, // conventionally ends with '\n'
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagObject {
    pub object: ObjectId,
    pub kind: ObjectKind,
    pub tag: String,
    pub tagger: Option<Signature>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Object {
    Blob(Vec<u8>),
    Tree(Vec<TreeEntry>),
    Commit(CommitObject),
    Tag(TagObject),
}

impl Object {
    pub fn kind(&self) -> ObjectKind {
        match self {
            Object::Blob(_) => ObjectKind::Blob,
            Object::Tree(_) => ObjectKind::Tree,
            Object::Commit(_) => ObjectKind::Commit,
            Object::Tag(_) => ObjectKind::Tag,
        }
    }

    /// Canonical body (without the "kind size\0" header).
    pub fn body(&self) -> Vec<u8> {
        match self {
            Object::Blob(d) => d.clone(),
            Object::Tree(entries) => encode_tree(entries),
            Object::Commit(c) => encode_commit(c),
            Object::Tag(t) => encode_tag(t),
        }
    }

    /// Full on-disk object bytes: "kind size\0" + body.
    pub fn encode(&self) -> Vec<u8> {
        let body = self.body();
        let mut out = Vec::with_capacity(body.len() + 32);
        out.extend_from_slice(format!("{} {}\0", self.kind().as_str(), body.len()).as_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Parse full on-disk object bytes (with header).
    pub fn from_encoded(data: &[u8]) -> Result<Object> {
        let nul = data
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| Error::msg("object: missing NUL in header"))?;
        let header = std::str::from_utf8(&data[..nul])?;
        let mut parts = header.splitn(2, ' ');
        let kind = ObjectKind::parse(parts.next().unwrap())?;
        let size: usize = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::msg("object: bad size in header"))?;
        if data.len() != nul + 1 + size {
            return err("object: size mismatch");
        }
        let body = &data[nul + 1..];
        Ok(match kind {
            ObjectKind::Blob => Object::Blob(body.to_vec()),
            ObjectKind::Tree => Object::Tree(parse_tree(body)?),
            ObjectKind::Commit => Object::Commit(parse_commit(body)?),
            ObjectKind::Tag => Object::Tag(parse_tag(body)?),
        })
    }
}

fn encode_tree(entries: &[TreeEntry]) -> Vec<u8> {
    let mut sorted: Vec<&TreeEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| tree_sort_key(&e.name, e.is_dir()));
    let mut out = Vec::new();
    for e in sorted {
        out.extend_from_slice(e.mode_str().as_bytes());
        out.push(b' ');
        out.extend_from_slice(&e.name);
        out.push(0);
        out.extend_from_slice(&e.id.0);
    }
    out
}

fn parse_tree(body: &[u8]) -> Result<Vec<TreeEntry>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < body.len() {
        let sp = body[pos..]
            .iter()
            .position(|&b| b == b' ')
            .ok_or_else(|| Error::msg("tree: missing space"))?
            + pos;
        let mode_s = std::str::from_utf8(&body[pos..sp])?;
        let mode = u32::from_str_radix(mode_s, 8)
            .map_err(|_| Error::msg(format!("tree: bad mode {:?}", mode_s)))?;
        let nul = body[sp + 1..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| Error::msg("tree: missing NUL"))?
            + sp
            + 1;
        let name = body[sp + 1..nul].to_vec();
        if nul + 21 > body.len() {
            return err("tree: truncated id");
        }
        let mut id = [0u8; 20];
        id.copy_from_slice(&body[nul + 1..nul + 21]);
        pos = nul + 21;
        out.push(TreeEntry {
            mode,
            name,
            id: ObjectId(id),
        });
    }
    Ok(out)
}

fn encode_commit(c: &CommitObject) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("tree {}\n", c.tree).as_bytes());
    for p in &c.parents {
        out.extend_from_slice(format!("parent {}\n", p).as_bytes());
    }
    out.extend_from_slice(format!("author {}\n", c.author.format()).as_bytes());
    out.extend_from_slice(format!("committer {}\n", c.committer.format()).as_bytes());
    out.push(b'\n');
    out.extend_from_slice(c.message.as_bytes());
    out
}

fn parse_commit(body: &[u8]) -> Result<CommitObject> {
    let mut tree: Option<ObjectId> = None;
    let mut parents = Vec::new();
    let mut author: Option<Signature> = None;
    let mut committer: Option<Signature> = None;
    let mut pos = 0usize;
    loop {
        if pos >= body.len() {
            break;
        }
        let end = body[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| pos + i)
            .unwrap_or(body.len());
        if end == pos {
            // blank line: message follows
            pos += 1;
            break;
        }
        let line = String::from_utf8_lossy(&body[pos..end]).into_owned();
        if !line.starts_with(' ') {
            // skip continuation lines (gpgsig etc.)
            if let Some(v) = line.strip_prefix("tree ") {
                tree = Some(ObjectId::from_hex(v.trim())?);
            } else if let Some(v) = line.strip_prefix("parent ") {
                parents.push(ObjectId::from_hex(v.trim())?);
            } else if let Some(v) = line.strip_prefix("author ") {
                author = Some(Signature::parse(v)?);
            } else if let Some(v) = line.strip_prefix("committer ") {
                committer = Some(Signature::parse(v)?);
            }
        }
        pos = end + 1;
    }
    let message = String::from_utf8_lossy(&body[pos.min(body.len())..]).into_owned();
    Ok(CommitObject {
        tree: tree.ok_or_else(|| Error::msg("commit: missing tree"))?,
        parents,
        author: author.ok_or_else(|| Error::msg("commit: missing author"))?,
        committer: committer.ok_or_else(|| Error::msg("commit: missing committer"))?,
        message,
    })
}

fn encode_tag(t: &TagObject) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("object {}\n", t.object).as_bytes());
    out.extend_from_slice(format!("type {}\n", t.kind.as_str()).as_bytes());
    out.extend_from_slice(format!("tag {}\n", t.tag).as_bytes());
    if let Some(tg) = &t.tagger {
        out.extend_from_slice(format!("tagger {}\n", tg.format()).as_bytes());
    }
    out.push(b'\n');
    out.extend_from_slice(t.message.as_bytes());
    out
}

fn parse_tag(body: &[u8]) -> Result<TagObject> {
    let mut object: Option<ObjectId> = None;
    let mut kind: Option<ObjectKind> = None;
    let mut tag: Option<String> = None;
    let mut tagger: Option<Signature> = None;
    let mut pos = 0usize;
    loop {
        if pos >= body.len() {
            break;
        }
        let end = body[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| pos + i)
            .unwrap_or(body.len());
        if end == pos {
            pos += 1;
            break;
        }
        let line = String::from_utf8_lossy(&body[pos..end]).into_owned();
        if !line.starts_with(' ') {
            if let Some(v) = line.strip_prefix("object ") {
                object = Some(ObjectId::from_hex(v.trim())?);
            } else if let Some(v) = line.strip_prefix("type ") {
                kind = Some(ObjectKind::parse(v.trim())?);
            } else if let Some(v) = line.strip_prefix("tag ") {
                tag = Some(v.trim().to_string());
            } else if let Some(v) = line.strip_prefix("tagger ") {
                tagger = Some(Signature::parse(v)?);
            }
        }
        pos = end + 1;
    }
    let message = String::from_utf8_lossy(&body[pos.min(body.len())..]).into_owned();
    Ok(TagObject {
        object: object.ok_or_else(|| Error::msg("tag: missing object"))?,
        kind: kind.ok_or_else(|| Error::msg("tag: missing type"))?,
        tag: tag.ok_or_else(|| Error::msg("tag: missing name"))?,
        tagger,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_roundtrip() {
        let o = Object::Blob(b"hello\n".to_vec());
        let enc = o.encode();
        assert_eq!(enc, b"blob 6\0hello\n".to_vec());
        assert_eq!(Object::from_encoded(&enc).unwrap(), o);
    }

    #[test]
    fn empty_blob_hash_is_known() {
        // The famous empty blob id.
        let id = crate::odb::hash_data(ObjectKind::Blob, b"");
        assert_eq!(id.to_hex(), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    }

    #[test]
    fn commit_roundtrip() {
        let c = CommitObject {
            tree: ObjectId::from_hex("0123456789012345678901234567890123456789").unwrap(),
            parents: vec![],
            author: Signature {
                name: "Test Author".into(),
                email: "test@example.com".into(),
                time: 1732640000,
                tz_offset: 300,
            },
            committer: Signature {
                name: "Test Author".into(),
                email: "test@example.com".into(),
                time: 1732640000,
                tz_offset: 300,
            },
            message: "Initial commit\n".into(),
        };
        let tree_hex = c.tree.to_hex();
        let o = Object::Commit(c);
        let enc = o.encode();
        let back = Object::from_encoded(&enc).unwrap();
        assert_eq!(back, o);
        let body = String::from_utf8(o.body()).unwrap();
        assert!(body.starts_with(&format!("tree {}\n", tree_hex)), "got: {}", body);
        assert!(body.contains("author Test Author <test@example.com> 1732640000 +0500\n"));
        assert!(body.ends_with("\n\nInitial commit\n"));
    }

    #[test]
    fn tree_roundtrip_and_sort() {
        let entries = vec![
            TreeEntry {
                mode: 0o100644,
                name: b"hello.txt".to_vec(),
                id: ObjectId::from_hex("0123456789012345678901234567890123456789").unwrap(),
            },
            TreeEntry {
                mode: 0o40000,
                name: b"lib".to_vec(),
                id: ObjectId::from_hex("1234567890012345678901234567890123456789").unwrap(),
            },
            TreeEntry {
                mode: 0o100755,
                name: b"run.sh".to_vec(),
                id: ObjectId::from_hex("2345678900012345678901234567890123456789").unwrap(),
            },
        ];
        let o = Object::Tree(entries);
        let enc = o.encode();
        let Object::Tree(back) = Object::from_encoded(&enc).unwrap() else {
            panic!("expected tree");
        };
        // lib (dir) sorts after hello.txt, before run.sh, because "lib/" < "run.sh"
        assert_eq!(back[0].name, b"hello.txt".to_vec());
        assert_eq!(back[1].name, b"lib".to_vec());
        assert_eq!(back[2].name, b"run.sh".to_vec());
        assert_eq!(back[2].mode_str(), "100755");
        assert_eq!(back[1].mode_str(), "40000");
    }

    #[test]
    fn signature_parse() {
        let s = Signature::parse("Test Author <test@example.com> 1732640000 +0500").unwrap();
        assert_eq!(s.name, "Test Author");
        assert_eq!(s.email, "test@example.com");
        assert_eq!(s.time, 1732640000);
        assert_eq!(s.tz_offset, 300);
        assert_eq!(s.format(), "Test Author <test@example.com> 1732640000 +0500");
    }

    #[test]
    fn date_formatting() {
        // 2026-11-26 19:05:00 +0500 in local time
        let epoch =
            crate::dates::days_from_civil(2026, 11, 26) * 86400 + 19 * 3600 + 5 * 60 - 5 * 3600;
        assert_eq!(
            crate::dates::format_date_medium(epoch, 300),
            "Thu Nov 26 19:05:00 2026 +0500"
        );
        assert_eq!(crate::dates::format_date_short(epoch, 300), "2026-11-26");
    }

    #[test]
    fn civil_roundtrip() {
        for z in [-1000i64, 0, 1, 19000, 20000] {
            let (y, m, d) = crate::dates::civil_from_days(z);
            assert_eq!(crate::dates::days_from_civil(y, m, d), z);
        }
    }
}
