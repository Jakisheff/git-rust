//! Building tree objects from the index and flattening trees to paths.

use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::index::Index;
use crate::object::{Object, TreeEntry};
use crate::odb::Odb;
use std::collections::BTreeMap;

enum Node {
    File {
        mode: u32,
        id: ObjectId,
    },
    Dir(BTreeMap<Vec<u8>, Node>),
}

fn insert(
    dir: &mut BTreeMap<Vec<u8>, Node>,
    comps: &[Vec<u8>],
    mode: u32,
    id: ObjectId,
) -> Result<()> {
    let head = &comps[0];
    if comps.len() == 1 {
        if matches!(dir.get(head), Some(Node::Dir(_))) {
            return err(format!(
                "file/directory conflict at {}",
                String::from_utf8_lossy(head)
            ));
        }
        dir.insert(head.clone(), Node::File { mode, id });
        return Ok(());
    }
    let entry = dir
        .entry(head.clone())
        .or_insert_with(|| Node::Dir(BTreeMap::new()));
    match entry {
        Node::File { .. } => err(format!(
            "directory/file conflict at {}",
            String::from_utf8_lossy(head)
        )),
        Node::Dir(sub) => insert(sub, &comps[1..], mode, id),
    }
}

fn write_dir(odb: &Odb, dir: &BTreeMap<Vec<u8>, Node>) -> Result<ObjectId> {
    let mut entries: Vec<TreeEntry> = Vec::new();
    for (name, node) in dir.iter() {
        match node {
            Node::File { mode, id } => entries.push(TreeEntry {
                mode: *mode,
                name: name.clone(),
                id: *id,
            }),
            Node::Dir(sub) => {
                let id = write_dir(odb, sub)?;
                entries.push(TreeEntry {
                    mode: 0o40000,
                    name: name.clone(),
                    id,
                });
            }
        }
    }
    entries.sort_by_key(|e| crate::object::tree_sort_key(&e.name, e.is_dir()));
    odb.write(&Object::Tree(entries))
}

/// Write the tree object matching the index's stage-0 entries.
pub fn write_tree_from_index(odb: &Odb, index: &Index) -> Result<ObjectId> {
    let mut root: BTreeMap<Vec<u8>, Node> = BTreeMap::new();
    for e in &index.entries {
        if e.stage != 0 {
            return err(format!(
                "unmerged entry in index: {}",
                String::from_utf8_lossy(&e.path)
            ));
        }
        let comps: Vec<Vec<u8>> = e.path.split(|&b| b == b'/').map(|c| c.to_vec()).collect();
        if comps.iter().any(|c| c.is_empty()) {
            return err(format!(
                "bad index path: {:?}",
                String::from_utf8_lossy(&e.path)
            ));
        }
        insert(&mut root, &comps, e.mode, e.id)?;
    }
    write_dir(odb, &root)
}

/// Flatten a tree recursively into (path, mode, id) leaf entries.
pub fn flatten_tree(odb: &Odb, tree: &ObjectId) -> Result<Vec<(Vec<u8>, u32, ObjectId)>> {
    let mut out = Vec::new();
    let mut prefix = Vec::new();
    walk_tree(odb, tree, &mut prefix, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn walk_tree(
    odb: &Odb,
    tree: &ObjectId,
    prefix: &mut Vec<u8>,
    out: &mut Vec<(Vec<u8>, u32, ObjectId)>,
) -> Result<()> {
    match odb.read(tree)? {
        Object::Tree(entries) => {
            for e in entries {
                let saved = prefix.len();
                if !prefix.is_empty() {
                    prefix.push(b'/');
                }
                prefix.extend_from_slice(&e.name);
                if e.is_dir() {
                    walk_tree(odb, &e.id, prefix, out)?;
                } else {
                    out.push((prefix.clone(), e.mode, e.id));
                }
                prefix.truncate(saved);
            }
            Ok(())
        }
        other => err(format!(
            "expected tree {} but found {}",
            tree,
            other.kind().as_str()
        )),
    }
}

/// The tree of a commit (peels tags).
pub fn commit_tree(odb: &Odb, commit: &ObjectId) -> Result<ObjectId> {
    match odb.read(commit)? {
        Object::Commit(c) => Ok(c.tree),
        Object::Tag(t) => commit_tree(odb, &t.object),
        other => err(format!(
            "expected commit but found {}",
            other.kind().as_str()
        )),
    }
}

/// Peel an object id to the underlying commit (for annotated tags).
pub fn peel_to_commit(odb: &Odb, id: &ObjectId) -> Result<ObjectId> {
    match odb.read(id)? {
        Object::Commit(_) => Ok(*id),
        Object::Tag(t) => peel_to_commit(odb, &t.object),
        other => Err(Error::msg(format!(
            "expected commit but found {}",
            other.kind().as_str()
        ))),
    }
}

/// Flatten a commit's tree.
pub fn flatten_commit(odb: &Odb, commit: &ObjectId) -> Result<Vec<(Vec<u8>, u32, ObjectId)>> {
    let tree = commit_tree(odb, commit)?;
    flatten_tree(odb, &tree)
}
