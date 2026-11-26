//! Tree-level three-way merge: produces a new index state + worktree files.

use crate::diff;
use crate::error::Result;
use crate::id::ObjectId;
use crate::index::{Index, IndexEntry};
use crate::object::Object;
use crate::odb::Odb;
use crate::repo::Repo;
use crate::treebuild::flatten_commit;
use crate::worktree;
use std::collections::BTreeSet;

type Flat = Vec<(Vec<u8>, u32, ObjectId)>;

fn find(flat: &Flat, path: &[u8]) -> Option<(Vec<u8>, u32, ObjectId)> {
    flat.iter().find(|(p, ..)| p == path).cloned()
}

fn blob(odb: &Odb, id: &ObjectId) -> Result<Vec<u8>> {
    match odb.read(id)? {
        Object::Blob(d) => Ok(d),
        other => Err(crate::error::Error::Msg(format!(
            "expected blob but found {}",
            other.kind().as_str()
        ))),
    }
}

/// Result of merging `theirs` into HEAD (ours). Updates `index` and the
/// worktree. Returns the list of conflicted paths (empty = clean merge).
pub fn merge_trees(
    repo: &Repo,
    ours: &ObjectId,
    theirs: &ObjectId,
    theirs_label: &str,
    index: &mut Index,
) -> Result<Vec<Vec<u8>>> {
    let odb = repo.odb();
    let workdir = repo.workdir()?.to_path_buf();

    let base_commit = crate::walk::merge_base(&odb, ours, theirs)?;
    let base_flat: Flat = match base_commit {
        Some(b) => flatten_commit(&odb, &b)?,
        None => Vec::new(),
    };
    let ours_flat = flatten_commit(&odb, ours)?;
    let theirs_flat = flatten_commit(&odb, theirs)?;

    let mut paths: BTreeSet<Vec<u8>> = BTreeSet::new();
    for (p, ..) in base_flat.iter().chain(ours_flat.iter()).chain(theirs_flat.iter()) {
        paths.insert(p.clone());
    }

    let mut conflicts: Vec<Vec<u8>> = Vec::new();

    for path in paths {
        let b = find(&base_flat, &path);
        let o = find(&ours_flat, &path);
        let t = find(&theirs_flat, &path);
        let bid = b.as_ref().map(|(_, _, i)| *i);
        let oid_ = o.as_ref().map(|(_, _, i)| *i);
        let tid = t.as_ref().map(|(_, _, i)| *i);
        let _bm = b.as_ref().map(|(_, m, _)| *m);
        let om = o.as_ref().map(|(_, m, _)| *m);
        let _tm = t.as_ref().map(|(_, m, _)| *m);

        let decision: Decision = match (bid, oid_, tid) {
            (Some(_), Some(oi), Some(ti)) if oi == ti => Decision::Keep, // ours == theirs
            (Some(bi), Some(oi), _) if bi == oi => Decision::TakeTheirs, // only theirs changed
            (Some(_), Some(_), Some(ti)) if Some(ti) == bid => Decision::Keep, // only ours changed
            (None, Some(_), None) => Decision::Keep,   // added by ours only
            (None, None, Some(_)) => Decision::TakeTheirs, // added by theirs only
            (Some(bi), Some(oi), None) if bi == oi => Decision::Delete, // theirs deleted, ours unchanged
            (Some(_), Some(_), None) => Decision::ConflictTheirsDeleted, // modify/delete
            (Some(bi), None, Some(ti)) if bi == ti => Decision::Delete, // ours deleted, theirs unchanged
            (Some(_), None, Some(_)) => Decision::ConflictOursDeleted, // ours deleted, theirs modified
            (Some(_), None, None) => Decision::Delete, // deleted on both sides
            (None, Some(oi), Some(ti)) if oi == ti => Decision::Keep, // added identically by both
            (None, Some(_), Some(_)) => Decision::ConflictBothAdded,
            (Some(_), Some(_), Some(_)) => Decision::ContentMerge,
            (None, None, None) => Decision::Keep, // unreachable: paths come from the union
        };

        match decision {
            Decision::Keep => {
                // index/worktree already hold ours version
                if index.get(&path).is_none() {
                    if let Some((_, m, i)) = o {
                        let entry = IndexEntry::from_fs(&workdir, &path, i)?;
                        let entry = with_mode(entry, m);
                        index.set(entry);
                    }
                }
            }
            Decision::TakeTheirs => {
                if let Some((_, m, i)) = t {
                    let content = blob(&odb, &i)?;
                    worktree::write_file(&workdir, &path, m, &content)?;
                    let entry = IndexEntry::from_fs(&workdir, &path, i)?;
                    let entry = with_mode(entry, m);
                    index.set(entry);
                }
            }
            Decision::Delete => {
                worktree::remove_file(&workdir, &path)?;
                index.remove_path(&path);
            }
            Decision::ConflictTheirsDeleted => {
                // keep ours in the worktree, stages 1 (base) and 2 (ours)
                index.remove_path(&path);
                if let Some((_, bm_, bid_)) = b {
                    index.entries.push(stage_entry(bm_, bid_, &path, 1));
                }
                index.entries.push(stage_entry(
                    om.unwrap_or(crate::index::MODE_REGULAR),
                    oid_.unwrap(),
                    &path,
                    2,
                ));
                conflicts.push(path);
            }
            Decision::ConflictOursDeleted => {
                // put theirs version in the worktree, stages 1 (base) and 3 (theirs)
                if let Some((_, m, i)) = t {
                    let content = blob(&odb, &i)?;
                    worktree::write_file(&workdir, &path, m, &content)?;
                    index.remove_path(&path);
                    if let Some((_, bm_, bid_)) = b {
                        index.entries.push(stage_entry(bm_, bid_, &path, 1));
                    }
                    index.entries.push(stage_entry(m, i, &path, 3));
                }
                conflicts.push(path);
            }
            Decision::ConflictBothAdded => {
                if let (Some((_, om_, oi)), Some((_, tm_, ti))) = (&o, &t) {
                    let o_content = blob(&odb, oi)?;
                    let t_content = blob(&odb, ti)?;
                    let chunks = diff::diff3(
                        &[],
                        &diff::split_lines(&o_content),
                        &diff::split_lines(&t_content),
                    );
                    let merged = diff::render_merge(&chunks, "HEAD", theirs_label);
                    worktree::write_file(&workdir, &path, *om_, &merged)?;
                    index.remove_path(&path);
                    index.entries.push(stage_entry(*om_, *oi, &path, 2));
                    index.entries.push(stage_entry(*tm_, *ti, &path, 3));
                }
                conflicts.push(path);
            }
            Decision::ContentMerge => {
                if let (Some((_, om_, oi)), Some((_, tm_, ti)), Some((_, bm_, bi))) = (&o, &t, &b) {
                    let base_content = blob(&odb, bi)?;
                    let o_content = blob(&odb, oi)?;
                    let t_content = blob(&odb, ti)?;
                    let chunks = diff::diff3(
                        &diff::split_lines(&base_content),
                        &diff::split_lines(&o_content),
                        &diff::split_lines(&t_content),
                    );
                    let mode = if om_ == bm_ { tm_ } else { om_ };
                    let merged = diff::render_merge(&chunks, "HEAD", theirs_label);
                    if diff::has_conflict(&chunks) {
                        worktree::write_file(&workdir, &path, *mode, &merged)?;
                        index.remove_path(&path);
                        index.entries.push(stage_entry(*bm_, *bi, &path, 1));
                        index.entries.push(stage_entry(*om_, *oi, &path, 2));
                        index.entries.push(stage_entry(*tm_, *ti, &path, 3));
                        conflicts.push(path);
                    } else {
                        let new_id = odb.write(&Object::Blob(merged.clone()))?;
                        worktree::write_file(&workdir, &path, *mode, &merged)?;
                        let entry = IndexEntry::from_fs(&workdir, &path, new_id)?;
                        let entry = with_mode(entry, *mode);
                        index.set(entry);
                    }
                }
            }
        }
    }
    Ok(conflicts)
}

fn with_mode(mut e: IndexEntry, mode: u32) -> IndexEntry {
    e.mode = mode;
    e
}

fn stage_entry(mode: u32, id: ObjectId, path: &[u8], stage: u16) -> IndexEntry {
    IndexEntry {
        ctime_s: 0,
        ctime_ns: 0,
        mtime_s: 0,
        mtime_ns: 0,
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        size: 0,
        id,
        stage,
        path: path.to_vec(),
    }
}

enum Decision {
    Keep,
    TakeTheirs,
    Delete,
    ContentMerge,
    ConflictTheirsDeleted,
    ConflictOursDeleted,
    ConflictBothAdded,
}

/// Cherry-pick style merge: apply the change from `picked_parent` to `picked`
/// onto the current HEAD tree. Used by revert and rebase.
pub fn merge_for_cherry_pick(
    repo: &Repo,
    picked_parent_tree: Option<ObjectId>,
    picked_tree: ObjectId,
    theirs_label: &str,
    index: &mut Index,
) -> Result<Vec<Vec<u8>>> {
    let odb = repo.odb();
    let head = repo
        .head_commit()?
        .ok_or_else(|| crate::error::Error::msg("no HEAD commit"))?;
    let head_tree = crate::treebuild::commit_tree(&odb, &head)?;
    let base_flat: Flat = match picked_parent_tree {
        Some(t) => crate::treebuild::flatten_tree(&odb, &t)?,
        None => Vec::new(),
    };
    let ours_flat = crate::treebuild::flatten_tree(&odb, &head_tree)?;
    let theirs_flat = crate::treebuild::flatten_tree(&odb, &picked_tree)?;

    let mut paths: BTreeSet<Vec<u8>> = BTreeSet::new();
    for (p, ..) in base_flat.iter().chain(ours_flat.iter()).chain(theirs_flat.iter()) {
        paths.insert(p.clone());
    }
    let workdir = repo.workdir()?.to_path_buf();
    let mut conflicts = Vec::new();

    for path in paths {
        let b = find(&base_flat, &path);
        let o = find(&ours_flat, &path);
        let t = find(&theirs_flat, &path);
        let bid = b.as_ref().map(|(_, _, i)| *i);
        let oid_ = o.as_ref().map(|(_, _, i)| *i);
        let tid = t.as_ref().map(|(_, _, i)| *i);
        let bm = b.as_ref().map(|(_, m, _)| *m);

        let same = |x: Option<ObjectId>, y: Option<ObjectId>| match (x, y) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        };

        if same(oid_, tid) {
            continue; // ours already has the picked content
        }
        if same(bid, tid) {
            continue; // nothing changed by the pick; keep ours (including absence)
        }
        if o.is_none() {
            // not in HEAD: the pick adds it (base didn't have it or HEAD lacks it)
            match t {
                Some((_, m, i)) => {
                    let content = blob(&odb, &i)?;
                    worktree::write_file(&workdir, &path, m, &content)?;
                    let entry = IndexEntry::from_fs(&workdir, &path, i)?;
                    let entry = with_mode(entry, m);
                    index.set(entry);
                }
                None => {
                    worktree::remove_file(&workdir, &path)?;
                    index.remove_path(&path);
                }
            }
            continue;
        }
        if t.is_none() {
            // pick deletes the path
            if same(bid, oid_) {
                worktree::remove_file(&workdir, &path)?;
                index.remove_path(&path);
            } else {
                index.remove_path(&path);
                if let Some((_, m, i)) = b {
                    index.entries.push(stage_entry(m, i, &path, 1));
                }
                if let Some((_, m, i)) = o {
                    index.entries.push(stage_entry(m, i, &path, 2));
                }
                conflicts.push(path);
            }
            continue;
        }
        // both present, content differs: 3-way
        let (_, om_, oi) = o.unwrap();
        let (_, tm_, ti) = t.unwrap();
        let base_content = match bid {
            Some(bi) => blob(&odb, &bi)?,
            None => Vec::new(),
        };
        let o_content = blob(&odb, &oi)?;
        let t_content = blob(&odb, &ti)?;
        let chunks = diff::diff3(
            &diff::split_lines(&base_content),
            &diff::split_lines(&o_content),
            &diff::split_lines(&t_content),
        );
        let mode = if om_ == bm.unwrap_or(om_) { tm_ } else { om_ };
        if diff::has_conflict(&chunks) {
            let merged = diff::render_merge(&chunks, "HEAD", theirs_label);
            worktree::write_file(&workdir, &path, mode, &merged)?;
            index.remove_path(&path);
            if let Some((_, m, i)) = b {
                index.entries.push(stage_entry(m, i, &path, 1));
            }
            index.entries.push(stage_entry(om_, oi, &path, 2));
            index.entries.push(stage_entry(tm_, ti, &path, 3));
            conflicts.push(path);
        } else {
            let merged = diff::render_merge(&chunks, "HEAD", theirs_label);
            let new_id = odb.write(&Object::Blob(merged.clone()))?;
            worktree::write_file(&workdir, &path, mode, &merged)?;
            let entry = IndexEntry::from_fs(&workdir, &path, new_id)?;
            let entry = with_mode(entry, mode);
            index.set(entry);
        }
    }
    Ok(conflicts)
}
