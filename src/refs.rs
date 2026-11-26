//! Refs, HEAD, packed-refs, reflogs.

use crate::error::{Error, Result};
use crate::id::ObjectId;
use crate::object::Signature;
use crate::util::atomic_write;
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    /// Full ref name, e.g. "refs/heads/main".
    Branch(String),
    Detached(ObjectId),
}

pub fn head_target(gitdir: &Path) -> Result<Head> {
    let s = fs::read_to_string(gitdir.join("HEAD"))
        .map_err(|_| Error::msg("no HEAD file (not a git repository?)"))?;
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("ref:") {
        Ok(Head::Branch(rest.trim().to_string()))
    } else {
        Ok(Head::Detached(ObjectId::from_hex(t)?))
    }
}

/// The commit id HEAD points to, if any.
pub fn resolve_head(gitdir: &Path) -> Result<Option<ObjectId>> {
    match head_target(gitdir)? {
        Head::Branch(name) => read_ref(gitdir, &name),
        Head::Detached(id) => Ok(Some(id)),
    }
}

pub fn read_ref(gitdir: &Path, name: &str) -> Result<Option<ObjectId>> {
    let p = gitdir.join(name);
    if p.is_file() {
        let s = fs::read_to_string(&p)?;
        let s = s.trim();
        if let Some(rest) = s.strip_prefix("ref:") {
            return read_ref(gitdir, rest.trim());
        }
        if s.is_empty() {
            return Ok(None);
        }
        return Ok(Some(ObjectId::from_hex(s)?));
    }
    read_packed_ref(gitdir, name)
}

fn read_packed_ref(gitdir: &Path, name: &str) -> Result<Option<ObjectId>> {
    for (rname, id) in read_packed_refs(gitdir)?.into_iter().flatten() {
        if rname == name {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn read_packed_refs(gitdir: &Path) -> Result<Option<Vec<(String, ObjectId)>>> {
    let path = gitdir.join("packed-refs");
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)?;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let mut it = line.trim().splitn(2, ' ');
        let hex = it.next().unwrap_or("");
        let rname = it.next().unwrap_or("");
        if rname.is_empty() {
            continue;
        }
        if let Ok(id) = ObjectId::from_hex(hex) {
            out.push((rname.to_string(), id));
        }
    }
    Ok(Some(out))
}

/// Update (or create) a ref, with a reflog line, mirroring into logs/HEAD
/// when HEAD points at this ref.
pub fn update_ref(
    gitdir: &Path,
    name: &str,
    id: ObjectId,
    log_msg: &str,
    committer: &Signature,
) -> Result<()> {
    let old = read_ref(gitdir, name)?;
    atomic_write(&gitdir.join(name), format!("{}\n", id).as_bytes())?;
    append_reflog(gitdir, name, old, id, log_msg, committer);
    if let Ok(Head::Branch(h)) = head_target(gitdir) {
        if h == name {
            append_reflog(gitdir, "HEAD", old, id, log_msg, committer);
        }
    }
    Ok(())
}

/// Append a raw reflog entry (used by clone and rebase finish).
pub fn log_entry(
    gitdir: &Path,
    refname: &str,
    old: Option<ObjectId>,
    new: ObjectId,
    msg: &str,
    committer: &Signature,
) {
    append_reflog(gitdir, refname, old, new, msg, committer);
}

fn append_reflog(
    gitdir: &Path,
    refname: &str,
    old: Option<ObjectId>,
    new: ObjectId,
    msg: &str,
    committer: &Signature,
) {
    let path = gitdir.join("logs").join(refname);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let line = format!(
        "{} {} {}\t{}\n",
        old.map(|o| o.to_hex()).unwrap_or_else(|| ObjectId::ZERO.to_hex()),
        new.to_hex(),
        committer.format(),
        msg
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Point HEAD at a branch (used by checkout and init).
pub fn set_head_branch(gitdir: &Path, branch: &str) -> Result<()> {
    atomic_write(&gitdir.join("HEAD"), format!("ref: {}\n", branch).as_bytes())
}

/// Append a git-style checkout entry to the HEAD reflog, after the switch.
/// `old` is the HEAD id before the switch.
pub fn checkout_reflog(
    gitdir: &Path,
    old: Option<ObjectId>,
    from: &str,
    to: &str,
    committer: &Signature,
) {
    let new = resolve_head(gitdir).ok().flatten().unwrap_or(ObjectId::ZERO);
    append_reflog(
        gitdir,
        "HEAD",
        old,
        new,
        &format!("checkout: moving from {} to {}", from, to),
        committer,
    );
}

/// Detach HEAD at a commit, with a reflog entry.
pub fn set_head_detached(
    gitdir: &Path,
    id: ObjectId,
    log_msg: &str,
    committer: &Signature,
) -> Result<()> {
    let old = resolve_head(gitdir).unwrap_or(None);
    atomic_write(&gitdir.join("HEAD"), format!("{}\n", id).as_bytes())?;
    append_reflog(gitdir, "HEAD", old, id, log_msg, committer);
    Ok(())
}

/// List refs under a prefix (e.g. "refs/heads"), loose first, packed merged.
pub fn list_refs(gitdir: &Path, prefix: &str) -> Result<Vec<(String, ObjectId)>> {
    let mut out: Vec<(String, ObjectId)> = Vec::new();
    let base = gitdir.join(prefix);
    if base.is_dir() {
        walk_loose(gitdir, &base, prefix, &mut out)?;
    }
    if let Some(packed) = read_packed_refs(gitdir)? {
        for (name, id) in packed {
            if name.starts_with(prefix) && !out.iter().any(|(n, _)| *n == name) {
                out.push((name, id));
            }
        }
    }
    out.sort();
    Ok(out)
}

fn walk_loose(
    gitdir: &Path,
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, ObjectId)>,
) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let sub = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", prefix, name)
        };
        if p.is_dir() {
            walk_loose(gitdir, &p, &sub, out)?;
        } else if p.is_file() {
            if let Ok(Some(id)) = read_ref(gitdir, &sub) {
                out.push((sub, id));
            }
        }
    }
    Ok(())
}

pub fn delete_ref(gitdir: &Path, name: &str) -> Result<()> {
    let _ = fs::remove_file(gitdir.join(name));
    let _ = fs::remove_file(gitdir.join("logs").join(name));
    Ok(())
}

/// Drop all reflogs (git reflog expire --expire=now --all).
pub fn expire_all_reflogs(gitdir: &Path) -> Result<()> {
    let logs = gitdir.join("logs");
    if logs.is_dir() {
        remove_files_recursively(&logs)?;
    }
    Ok(())
}

fn remove_files_recursively(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let e = entry?;
        let p = e.path();
        if p.is_dir() {
            remove_files_recursively(&p)?;
        } else {
            let _ = fs::remove_file(&p);
        }
    }
    Ok(())
}

/// The branch HEAD points at, if any (short name like "main").
pub fn current_branch(gitdir: &Path) -> Result<Option<String>> {
    match head_target(gitdir)? {
        Head::Branch(name) => Ok(Some(
            name.strip_prefix("refs/heads/").unwrap_or(&name).to_string(),
        )),
        Head::Detached(_) => Ok(None),
    }
}

pub fn ref_exists(gitdir: &Path, name: &str) -> Result<bool> {
    Ok(read_ref(gitdir, name)?.is_some())
}

/// Validate a branch name loosely (no "..", no leading '-', no whitespace).
pub fn valid_branch_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.contains(' ')
        && name != "HEAD"
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'?' && b != b'*' && b != b'[' && b != b'\\')
}
