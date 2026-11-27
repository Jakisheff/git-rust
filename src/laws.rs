//! Conservation laws of a git repository, expressed as types.
//!
//! A conservation law is an invariant that every healthy repository holds
//! no matter which sequence of operations produced it: objects referenced
//! by other objects always resolve, refs never point into the void, the
//! index never stages a missing blob, the object database never loses (or
//! rewrites) an object it has stored, and trees are always stored in the
//! canonical sort order. This is the same class of properties real git
//! checks with `git fsck --strict`, expressed as values implementing
//! [`ConservationLaw`].
//!
//! The laws operate on the actual repository types ([`Repo`],
//! [`Odb`](crate::odb::Odb), index, refs) — there is no separate model of
//! the on-disk state.
//!
//! [`verify_all_laws`] runs every law and returns one human-readable line
//! per violated law; an empty vector means the repository is sound.

use crate::id::ObjectId;
use crate::index::MODE_GITLINK;
use crate::object::{tree_sort_key, Object};
use crate::odb::hash_encoded;
use crate::pack;
use crate::refs;
use crate::repo::Repo;
use flate2::read::ZlibDecoder;
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Read;

/// A conservation law: an invariant that holds for every healthy
/// repository, independent of the operation history that produced it.
///
/// `holds` is a predicate over the repository state; `describe_violation`
/// returns a human-readable explanation of what is broken, or an empty
/// string when the law holds (empty string ⇔ `holds` is true). Computing
/// both separately walks the repository twice, so callers wanting the
/// explanation should call `describe_violation` first.
pub trait ConservationLaw {
    /// Short, stable name of the law (used as the violation prefix).
    fn name(&self) -> &'static str;

    /// Does the law hold for this repository right now?
    fn holds(&self, repo: &Repo) -> bool;

    /// Description of the violation(s), or an empty string if the law holds.
    fn describe_violation(&self, repo: &Repo) -> String;
}

/// All object ids visible in the repository: loose objects plus packfile
/// entries, sorted and deduplicated (deterministic reporting).
fn all_object_ids(repo: &Repo) -> Vec<ObjectId> {
    let odb = repo.odb();
    let mut ids: Vec<ObjectId> = odb.loose_ids().unwrap_or_default();
    if let Ok(packs) = pack::find_packs(&odb) {
        for p in &packs {
            for e in &p.entries {
                ids.push(e.id);
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

fn join_violations(violations: Vec<String>) -> String {
    if violations.is_empty() {
        String::new()
    } else {
        violations.join("; ")
    }
}

// ---------------------------------------------------------------------------
// Law 1: object closure
// ---------------------------------------------------------------------------

/// Every reference from a stored object resolves to an existing object:
/// a commit's tree and parents, a tree's entries, a tag's target.
///
/// Gitlink entries (submodules, mode `0o160000`) are exempt: the submodule's
/// commit legitimately lives in another repository. This is the
/// connectivity half of `git fsck`.
#[derive(Debug, Clone, Copy)]
pub struct ObjectClosure;

fn object_closure_violations(repo: &Repo) -> Vec<String> {
    let odb = repo.odb();
    let mut out = Vec::new();
    for id in all_object_ids(repo) {
        let obj = match odb.read(&id) {
            Ok(o) => o,
            Err(e) => {
                out.push(format!("object {} is unreadable: {}", id, e));
                continue;
            }
        };
        // (what the reference is called, the id it points to)
        let mut referenced: Vec<(&'static str, ObjectId)> = Vec::new();
        match &obj {
            Object::Commit(c) => {
                referenced.push(("tree", c.tree));
                for p in &c.parents {
                    referenced.push(("parent", *p));
                }
            }
            Object::Tree(entries) => {
                for e in entries {
                    if e.mode == MODE_GITLINK {
                        continue; // submodule commit, may live elsewhere
                    }
                    referenced.push(("entry", e.id));
                }
            }
            Object::Tag(t) => referenced.push(("tag target", t.object)),
            Object::Blob(_) => {}
        }
        let kind = obj.kind().as_str();
        for (what, rid) in referenced {
            if !odb.exists(&rid) {
                out.push(format!(
                    "{} {} references missing {} {}",
                    kind, id, what, rid
                ));
            }
        }
    }
    out
}

impl ConservationLaw for ObjectClosure {
    fn name(&self) -> &'static str {
        "ObjectClosure"
    }

    fn holds(&self, repo: &Repo) -> bool {
        object_closure_violations(repo).is_empty()
    }

    fn describe_violation(&self, repo: &Repo) -> String {
        join_violations(object_closure_violations(repo))
    }
}

// ---------------------------------------------------------------------------
// Law 2: ref integrity
// ---------------------------------------------------------------------------

/// Every ref under `refs/heads/` and `refs/tags/` points to an object that
/// exists in the ODB.
#[derive(Debug, Clone, Copy)]
pub struct RefIntegrity;

fn ref_integrity_violations(repo: &Repo) -> Vec<String> {
    let odb = repo.odb();
    let mut out = Vec::new();
    for prefix in ["refs/heads", "refs/tags"] {
        match refs::list_refs(&repo.gitdir, prefix) {
            Ok(list) => {
                for (name, id) in list {
                    if !odb.exists(&id) {
                        out.push(format!("ref {} points to missing object {}", name, id));
                    }
                }
            }
            Err(e) => out.push(format!("refs under {} could not be read: {}", prefix, e)),
        }
    }
    out
}

impl ConservationLaw for RefIntegrity {
    fn name(&self) -> &'static str {
        "RefIntegrity"
    }

    fn holds(&self, repo: &Repo) -> bool {
        ref_integrity_violations(repo).is_empty()
    }

    fn describe_violation(&self, repo: &Repo) -> String {
        join_violations(ref_integrity_violations(repo))
    }
}

// ---------------------------------------------------------------------------
// Law 3: index blob integrity
// ---------------------------------------------------------------------------

/// Every entry in the index resolves to an existing blob in the ODB.
/// Gitlink entries (submodules) are exempt, as in [`ObjectClosure`].
#[derive(Debug, Clone, Copy)]
pub struct IndexBlobIntegrity;

fn index_blob_violations(repo: &Repo) -> Vec<String> {
    let odb = repo.odb();
    let index = match repo.index() {
        Ok(i) => i,
        Err(e) => return vec![format!("index could not be read: {}", e)],
    };
    let mut out = Vec::new();
    for e in &index.entries {
        if e.mode == MODE_GITLINK {
            continue; // submodule commit, may live elsewhere
        }
        let path = String::from_utf8_lossy(&e.path);
        if !odb.exists(&e.id) {
            out.push(format!(
                "index entry '{}' references missing blob {}",
                path, e.id
            ));
            continue;
        }
        match odb.read(&e.id) {
            Ok(Object::Blob(_)) => {}
            Ok(other) => out.push(format!(
                "index entry '{}' references a {} {}, not a blob",
                path,
                other.kind().as_str(),
                e.id
            )),
            Err(er) => out.push(format!(
                "index entry '{}' references unreadable blob {}: {}",
                path, e.id, er
            )),
        }
    }
    out
}

impl ConservationLaw for IndexBlobIntegrity {
    fn name(&self) -> &'static str {
        "IndexBlobIntegrity"
    }

    fn holds(&self, repo: &Repo) -> bool {
        index_blob_violations(repo).is_empty()
    }

    fn describe_violation(&self, repo: &Repo) -> String {
        join_violations(index_blob_violations(repo))
    }
}

// ---------------------------------------------------------------------------
// Law 4: hash monotonicity (the ODB is append-only)
// ---------------------------------------------------------------------------

/// The ODB only grows: adding objects never removes or changes existing
/// ones. The law checks two observable consequences:
///
/// * **temporal**: every object id recorded at the last [`checkpoint`]
///   still exists (call [`checkpoint`] after each mutation to observe the
///   transition; a fresh instance has no memory and skips this half);
/// * **content**: every loose object file still hashes to the id in its
///   path (exactly what [`Odb::write`] guarantees: the file is the zlib
///   stream of the canonical bytes whose SHA-1 is the id), so a written
///   object can never silently change identity.
///
/// Packfiles are written once and never rewritten in place, so the content
/// half only inspects loose objects.
///
/// [`checkpoint`]: HashMonotone::checkpoint
/// [`Odb::write`]: crate::odb::Odb::write
#[derive(Debug, Default)]
pub struct HashMonotone {
    /// Object ids observed at the last checkpoint; they must all survive.
    seen: RefCell<HashSet<ObjectId>>,
}

impl HashMonotone {
    pub fn new() -> HashMonotone {
        HashMonotone {
            seen: RefCell::new(HashSet::new()),
        }
    }

    /// Record the current object set as the baseline that must survive
    /// until the next check.
    pub fn checkpoint(&self, repo: &Repo) {
        let ids: HashSet<ObjectId> = all_object_ids(repo).into_iter().collect();
        *self.seen.borrow_mut() = ids;
    }
}

fn hash_monotone_violations(repo: &Repo, seen: &HashSet<ObjectId>) -> Vec<String> {
    let odb = repo.odb();
    let mut out = Vec::new();

    // Temporal half: nothing from the last checkpoint may disappear.
    let mut previous: Vec<ObjectId> = seen.iter().copied().collect();
    previous.sort();
    for id in previous {
        if !odb.exists(&id) {
            out.push(format!(
                "object {} existed at the last checkpoint but is gone now",
                id
            ));
        }
    }

    // Content half: a loose file must still hash to its own id.
    let loose = match odb.loose_ids() {
        Ok(ids) => ids,
        Err(e) => return vec![format!("loose objects could not be listed: {}", e)],
    };
    for id in loose {
        let hex = id.to_hex();
        let path = odb.dir.join(&hex[..2]).join(&hex[2..]);
        let raw = match std::fs::read(&path) {
            Ok(r) => r,
            Err(e) => {
                out.push(format!("loose object {} could not be read: {}", id, e));
                continue;
            }
        };
        let mut data = Vec::new();
        if let Err(e) = ZlibDecoder::new(&raw[..]).read_to_end(&mut data) {
            out.push(format!("loose object {} does not decompress: {}", id, e));
            continue;
        }
        let actual = hash_encoded(&data);
        if actual != id {
            out.push(format!(
                "loose object {} contains data hashing to {}: the file changed after write",
                id, actual
            ));
        }
    }
    out
}

impl ConservationLaw for HashMonotone {
    fn name(&self) -> &'static str {
        "HashMonotone"
    }

    fn holds(&self, repo: &Repo) -> bool {
        let seen = self.seen.borrow();
        hash_monotone_violations(repo, &seen).is_empty()
    }

    fn describe_violation(&self, repo: &Repo) -> String {
        let seen = self.seen.borrow();
        join_violations(hash_monotone_violations(repo, &seen))
    }
}

// ---------------------------------------------------------------------------
// Law 5: tree sort order
// ---------------------------------------------------------------------------

/// Every tree object is stored with its entries in the canonical git tree
/// sort order ([`tree_sort_key`]): plain byte order by name, with
/// directory names comparing as if they had a trailing '/'.
#[derive(Debug, Clone, Copy)]
pub struct TreeSortOrder;

fn tree_sort_violations(repo: &Repo) -> Vec<String> {
    let odb = repo.odb();
    let mut out = Vec::new();
    for id in all_object_ids(repo) {
        if let Ok(Object::Tree(entries)) = odb.read(&id) {
            for pair in entries.windows(2) {
                let a = tree_sort_key(&pair[0].name, pair[0].is_dir());
                let b = tree_sort_key(&pair[1].name, pair[1].is_dir());
                if a >= b {
                    out.push(format!(
                        "tree {} stores '{}' before '{}', violating the git tree sort rule",
                        id,
                        String::from_utf8_lossy(&pair[0].name),
                        String::from_utf8_lossy(&pair[1].name)
                    ));
                    break;
                }
            }
        }
    }
    out
}

impl ConservationLaw for TreeSortOrder {
    fn name(&self) -> &'static str {
        "TreeSortOrder"
    }

    fn holds(&self, repo: &Repo) -> bool {
        tree_sort_violations(repo).is_empty()
    }

    fn describe_violation(&self, repo: &Repo) -> String {
        join_violations(tree_sort_violations(repo))
    }
}

// ---------------------------------------------------------------------------
// Verifier
// ---------------------------------------------------------------------------

/// Fresh instances of every conservation law.
///
/// `HashMonotone` starts with no memory, so it verifies only the content
/// half (stored files still hash to their ids). To check the temporal
/// half, hold one `HashMonotone` across mutations and call
/// [`HashMonotone::checkpoint`] after each step.
pub fn all_laws() -> Vec<Box<dyn ConservationLaw>> {
    vec![
        Box::new(ObjectClosure),
        Box::new(RefIntegrity),
        Box::new(IndexBlobIntegrity),
        Box::new(HashMonotone::new()),
        Box::new(TreeSortOrder),
    ]
}

/// Verify every conservation law; an empty vector means they all hold.
/// Otherwise each entry is `"LawName: description"`.
pub fn verify_all_laws(repo: &Repo) -> Vec<String> {
    all_laws()
        .iter()
        .filter_map(|law| {
            let description = law.describe_violation(repo);
            if description.is_empty() {
                None
            } else {
                Some(format!("{}: {}", law.name(), description))
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Property-based verification
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::IndexEntry;
    use crate::object::{CommitObject, ObjectKind, Signature, TagObject, TreeEntry};
    use crate::odb::hash_data;
    use crate::treebuild;
    use crate::util::atomic_write;
    use flate2::write::ZlibEncoder;
    use proptest::prelude::*;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    // -----------------------------------------------------------------
    // Test scaffolding: a throwaway repository plus library-level
    // equivalents of the mgit operations (same code paths the commands
    // use: Odb::write, IndexEntry::from_fs, Index::write,
    // treebuild::write_tree_from_index, refs::update_ref).
    // -----------------------------------------------------------------

    struct TmpRepo {
        repo: Repo,
    }

    impl TmpRepo {
        fn new() -> TmpRepo {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .subsec_nanos();
            let dir = std::env::temp_dir().join(format!(
                "mgit-laws-{}-{}-{}",
                std::process::id(),
                nanos,
                seq
            ));
            let repo = Repo::init(&dir, false, "main").expect("repo init");
            TmpRepo { repo }
        }
    }

    impl Drop for TmpRepo {
        fn drop(&mut self) {
            if let Some(w) = &self.repo.workdir {
                let _ = fs::remove_dir_all(w);
            }
        }
    }

    fn test_signature() -> Signature {
        Signature {
            name: "Laws Test".into(),
            email: "laws@example.com".into(),
            time: 1732640000,
            tz_offset: 300,
        }
    }

    fn loose_path(repo: &Repo, id: &ObjectId) -> PathBuf {
        let hex = id.to_hex();
        repo.gitdir.join("objects").join(&hex[..2]).join(&hex[2..])
    }

    fn delete_loose(repo: &Repo, id: &ObjectId) {
        fs::remove_file(loose_path(repo, id)).expect("remove loose object");
    }

    fn compress_bytes(data: &[u8]) -> Vec<u8> {
        let mut e = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).expect("zlib write");
        e.finish().expect("zlib finish")
    }

    /// Write full object bytes ("kind size\0" + body) as a loose object,
    /// bypassing the canonicalization `Object::encode` performs. This is
    /// how a corrupted object would appear on disk. Returns its id.
    fn write_loose_raw(repo: &Repo, full: &[u8]) -> ObjectId {
        let id = hash_encoded(full);
        let hex = id.to_hex();
        let sub = repo.gitdir.join("objects").join(&hex[..2]);
        fs::create_dir_all(&sub).expect("create object dir");
        fs::write(sub.join(&hex[2..]), compress_bytes(full)).expect("write loose object");
        id
    }

    /// Encode tree entries exactly as stored, WITHOUT sorting — the
    /// corruption the TreeSortOrder law must catch.
    fn raw_tree_body(entries: &[TreeEntry]) -> Vec<u8> {
        let mut body = Vec::new();
        for e in entries {
            body.extend_from_slice(e.mode_str().as_bytes());
            body.push(b' ');
            body.extend_from_slice(&e.name);
            body.push(0);
            body.extend_from_slice(&e.id.0);
        }
        let mut full = format!("tree {}\0", body.len()).into_bytes();
        full.extend_from_slice(&body);
        full
    }

    /// `mgit add <path>`: write the workdir file, store the blob, stage it.
    fn add_file(repo: &Repo, rel: &str, content: &[u8]) -> ObjectId {
        let workdir = repo.workdir().expect("workdir");
        let abs = workdir.join(rel);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&abs, content).expect("write workdir file");
        let id = repo
            .odb()
            .write(&Object::Blob(content.to_vec()))
            .expect("write blob");
        let mut index = repo.index().expect("read index");
        let entry = IndexEntry::from_fs(workdir, rel.as_bytes(), id).expect("index entry");
        index.set(entry);
        index.write(&repo.gitdir).expect("write index");
        id
    }

    /// `mgit commit -m <msg>`: tree from the index, commit object, ref
    /// update on the current branch.
    fn commit_staged(repo: &Repo, message: &str) -> ObjectId {
        let odb = repo.odb();
        let index = repo.index().expect("read index");
        let tree = treebuild::write_tree_from_index(&odb, &index).expect("write tree");
        let parents: Vec<ObjectId> = repo.head_commit().expect("resolve head").into_iter().collect();
        let sig = test_signature();
        let commit = Object::Commit(CommitObject {
            tree,
            parents,
            author: sig.clone(),
            committer: sig.clone(),
            message: format!("{}\n", message),
        });
        let id = odb.write(&commit).expect("write commit");
        let branch = refs::current_branch(&repo.gitdir)
            .expect("current branch")
            .expect("on a branch");
        let refname = format!("refs/heads/{}", branch);
        refs::update_ref(&repo.gitdir, &refname, id, &format!("commit: {}", message), &sig)
            .expect("update ref");
        id
    }

    /// `mgit branch <name>`: point a new ref at HEAD's commit.
    fn create_branch(repo: &Repo, name: &str) {
        let head = repo
            .head_commit()
            .expect("resolve head")
            .expect("head commit");
        refs::update_ref(
            &repo.gitdir,
            &format!("refs/heads/{}", name),
            head,
            "branch: Created from HEAD",
            &test_signature(),
        )
        .expect("create branch");
    }

    /// `mgit tag <name>`: lightweight tag, ref written directly
    /// (as commands::tag does).
    fn create_lightweight_tag(repo: &Repo, name: &str) {
        let head = repo
            .head_commit()
            .expect("resolve head")
            .expect("head commit");
        atomic_write(
            &repo.gitdir.join(format!("refs/tags/{}", name)),
            format!("{}\n", head).as_bytes(),
        )
        .expect("write tag ref");
    }

    /// Annotated tag: a Tag object plus the ref pointing at it.
    fn create_annotated_tag(repo: &Repo, name: &str) -> ObjectId {
        let head = repo
            .head_commit()
            .expect("resolve head")
            .expect("head commit");
        let tag = Object::Tag(TagObject {
            object: head,
            kind: ObjectKind::Commit,
            tag: name.to_string(),
            tagger: Some(test_signature()),
            message: format!("tag {}\n", name),
        });
        let id = repo.odb().write(&tag).expect("write tag object");
        atomic_write(
            &repo.gitdir.join(format!("refs/tags/{}", name)),
            format!("{}\n", id).as_bytes(),
        )
        .expect("write tag ref");
        id
    }

    fn file_path(i: usize, nested: bool) -> String {
        if nested {
            format!("sub{}/file{}.txt", i % 2, i)
        } else {
            format!("file{}.txt", i)
        }
    }

    /// Verify all laws plus a persistent HashMonotone at one step of a
    /// scenario; records the checkpoint on success. Returns the failure
    /// message, or None when everything holds.
    fn step_ok(repo: &Repo, monotone: &HashMonotone) -> Option<String> {
        let violations = verify_all_laws(repo);
        if !violations.is_empty() {
            return Some(format!("law violations: {:#?}", violations));
        }
        if !monotone.holds(repo) {
            return Some(format!(
                "HashMonotone: {}",
                monotone.describe_violation(repo)
            ));
        }
        monotone.checkpoint(repo);
        None
    }

    fn assert_step(repo: &Repo, monotone: &HashMonotone) {
        if let Some(msg) = step_ok(repo, monotone) {
            panic!("{}", msg);
        }
    }

    /// Short alphabetic names for generated tree entries.
    fn tree_name() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            any::<u8>().prop_map(|b| (b'a' + (b % 26)) as char),
            1..8,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    // -----------------------------------------------------------------
    // Property 1: random object sequences. Blobs, then trees referencing
    // only existing ids, then commits referencing existing trees and
    // earlier commits; the laws must hold after every single addition.
    // -----------------------------------------------------------------

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn laws_hold_while_adding_random_objects(
            blob_bodies in proptest::collection::vec(any::<Vec<u8>>(), 0..8),
            tree_specs in proptest::collection::vec(
                proptest::collection::vec((tree_name(), any::<bool>()), 0..5),
                0..5,
            ),
            wants_parent in proptest::collection::vec(any::<bool>(), 0..5),
        ) {
            let t = TmpRepo::new();
            let repo = &t.repo;
            let odb = repo.odb();
            let monotone = HashMonotone::new();
            monotone.checkpoint(repo);

            let mut blob_ids: Vec<ObjectId> = Vec::new();
            for body in &blob_bodies {
                let id = odb.write(&Object::Blob(body.clone())).unwrap();
                blob_ids.push(id);
                assert_step(repo, &monotone);
            }

            let mut tree_ids: Vec<ObjectId> = Vec::new();
            for spec in &tree_specs {
                let mut entries: Vec<TreeEntry> = Vec::new();
                let mut used: std::collections::HashSet<Vec<u8>> = Default::default();
                for (i, (name, as_dir)) in spec.iter().enumerate() {
                    let name = name.as_bytes().to_vec();
                    if !used.insert(name.clone()) {
                        continue; // duplicate names are not valid trees
                    }
                    let as_tree = *as_dir && !tree_ids.is_empty();
                    let id = if as_tree {
                        tree_ids[(i + 1) % tree_ids.len()]
                    } else if !blob_ids.is_empty() {
                        blob_ids[(i * 3 + 1) % blob_ids.len()]
                    } else {
                        continue;
                    };
                    entries.push(TreeEntry {
                        mode: if as_tree { 0o40000 } else { 0o100644 },
                        name,
                        id,
                    });
                }
                if entries.is_empty() {
                    continue;
                }
                let id = odb.write(&Object::Tree(entries)).unwrap();
                tree_ids.push(id);
                assert_step(repo, &monotone);
            }

            let mut commit_ids: Vec<ObjectId> = Vec::new();
            for (k, has_parent) in wants_parent.iter().enumerate() {
                if tree_ids.is_empty() {
                    break; // a commit needs a tree to reference
                }
                let mut parents = Vec::new();
                if *has_parent {
                    if let Some(last) = commit_ids.last() {
                        parents.push(*last);
                    }
                }
                let sig = test_signature();
                let commit = Object::Commit(CommitObject {
                    tree: tree_ids[k % tree_ids.len()],
                    parents,
                    author: sig.clone(),
                    committer: sig,
                    message: format!("commit {}\n", k),
                });
                let id = odb.write(&commit).unwrap();
                commit_ids.push(id);
                assert_step(repo, &monotone);
            }
        }
    }

    // -----------------------------------------------------------------
    // Property 2: full scenario (init, add, commit, more edits + commit,
    // branch, tag) with the laws verified at every step.
    // -----------------------------------------------------------------

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        #[test]
        fn laws_hold_across_add_commit_branch_tag(
            initial in proptest::collection::vec((any::<bool>(), any::<Vec<u8>>()), 1..6),
            second_round in proptest::collection::vec((any::<bool>(), any::<Vec<u8>>()), 0..4),
            annotated_tag in any::<bool>(),
            branch_suffix in 0u16..64,
        ) {
            let t = TmpRepo::new();
            let repo = &t.repo;
            let monotone = HashMonotone::new();
            monotone.checkpoint(repo);

            // add files (some nested, to build multi-level trees)
            let initial_paths: Vec<String> = initial
                .iter()
                .enumerate()
                .map(|(i, (nested, _))| file_path(i, *nested))
                .collect();
            for (i, (_, content)) in initial.iter().enumerate() {
                add_file(repo, &initial_paths[i], content);
                assert_step(repo, &monotone);
            }

            // commit
            commit_staged(repo, "initial commit");
            assert_step(repo, &monotone);

            // second round: modify existing files and add new ones
            for (i, (modify, content)) in second_round.iter().enumerate() {
                let path = if *modify {
                    initial_paths[i % initial_paths.len()].clone()
                } else {
                    format!("round2_{}.txt", i)
                };
                add_file(repo, &path, content);
                assert_step(repo, &monotone);
            }
            if !second_round.is_empty() {
                commit_staged(repo, "second commit");
                assert_step(repo, &monotone);
            }

            // branch
            create_branch(repo, &format!("topic{}", branch_suffix));
            assert_step(repo, &monotone);

            // tag: lightweight or annotated
            if annotated_tag {
                create_annotated_tag(repo, "v1");
            } else {
                create_lightweight_tag(repo, "v1");
            }
            assert_step(repo, &monotone);
        }
    }

    // -----------------------------------------------------------------
    // Property 3: mutation testing. Corrupt exactly one thing at a time;
    // the corresponding law must fail while the others keep holding.
    // -----------------------------------------------------------------

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(16))]

        #[test]
        fn mutations_fail_their_corresponding_law(
            contents in proptest::collection::vec(any::<Vec<u8>>(), 1..5),
        ) {
            let t = TmpRepo::new();
            let repo = &t.repo;
            let monotone = HashMonotone::new();
            monotone.checkpoint(repo);

            for (i, content) in contents.iter().enumerate() {
                add_file(repo, &format!("file{}.txt", i), content);
                assert_step(repo, &monotone);
            }
            let head = commit_staged(repo, "initial");
            create_branch(repo, "topic");
            create_annotated_tag(repo, "v1");
            assert_step(repo, &monotone);

            let odb = repo.odb();
            let tree_id = match odb.read(&head).unwrap() {
                Object::Commit(c) => c.tree,
                other => panic!("expected a commit, got {}", other.kind().as_str()),
            };
            let blob_id = repo.index().unwrap().entries[0].id;

            // --- Mutation 1: delete an object referenced by a commit.
            // ObjectClosure fails; everything else keeps holding.
            let tree_obj = odb.read(&tree_id).unwrap();
            delete_loose(repo, &tree_id);
            assert!(
                !ObjectClosure.holds(repo),
                "ObjectClosure should fail: {}",
                ObjectClosure.describe_violation(repo)
            );
            assert!(ObjectClosure.describe_violation(repo).contains(&tree_id.to_hex()));
            assert!(RefIntegrity.holds(repo), "{}", RefIntegrity.describe_violation(repo));
            assert!(IndexBlobIntegrity.holds(repo), "{}", IndexBlobIntegrity.describe_violation(repo));
            assert!(TreeSortOrder.holds(repo), "{}", TreeSortOrder.describe_violation(repo));
            assert!(HashMonotone::new().holds(repo), "{}", HashMonotone::new().describe_violation(repo));
            let report = verify_all_laws(repo);
            assert_eq!(report.len(), 1, "expected exactly one violated law: {:?}", report);
            assert!(report[0].starts_with("ObjectClosure:"), "{:?}", report);
            odb.write(&tree_obj).unwrap(); // repair
            assert_step(repo, &monotone);

            // --- Mutation 2: point a ref at a missing hash.
            // RefIntegrity fails.
            let ghost = ObjectId::from_hex("3333333333333333333333333333333333333333").unwrap();
            assert!(!odb.exists(&ghost));
            fs::write(repo.gitdir.join("refs/heads/ghost"), format!("{}\n", ghost)).unwrap();
            assert!(
                !RefIntegrity.holds(repo),
                "RefIntegrity should fail: {}",
                RefIntegrity.describe_violation(repo)
            );
            assert!(ObjectClosure.holds(repo), "{}", ObjectClosure.describe_violation(repo));
            assert!(IndexBlobIntegrity.holds(repo), "{}", IndexBlobIntegrity.describe_violation(repo));
            assert!(TreeSortOrder.holds(repo), "{}", TreeSortOrder.describe_violation(repo));
            assert!(HashMonotone::new().holds(repo), "{}", HashMonotone::new().describe_violation(repo));
            refs::delete_ref(&repo.gitdir, "refs/heads/ghost").unwrap(); // repair
            assert_step(repo, &monotone);

            // --- Mutation 3: store a tree with unsorted entries.
            // TreeSortOrder fails.
            let unsorted = vec![
                TreeEntry { mode: 0o100644, name: b"zz.txt".to_vec(), id: blob_id },
                TreeEntry { mode: 0o100644, name: b"aa.txt".to_vec(), id: blob_id },
            ];
            let bad_tree = write_loose_raw(repo, &raw_tree_body(&unsorted));
            assert!(odb.exists(&bad_tree));
            assert!(
                !TreeSortOrder.holds(repo),
                "TreeSortOrder should fail: {}",
                TreeSortOrder.describe_violation(repo)
            );
            assert!(ObjectClosure.holds(repo), "{}", ObjectClosure.describe_violation(repo));
            assert!(RefIntegrity.holds(repo), "{}", RefIntegrity.describe_violation(repo));
            assert!(IndexBlobIntegrity.holds(repo), "{}", IndexBlobIntegrity.describe_violation(repo));
            assert!(HashMonotone::new().holds(repo), "{}", HashMonotone::new().describe_violation(repo));
            delete_loose(repo, &bad_tree); // repair
            assert_step(repo, &monotone);

            // --- Mutation 4: replace a stored object's bytes with another
            // valid object. The file no longer hashes to its id, so the
            // ODB was not append-only: HashMonotone fails.
            let original = odb.read(&blob_id).unwrap();
            let mut replacement = b"mutated blob body\n".to_vec();
            while hash_data(ObjectKind::Blob, &replacement) == blob_id {
                replacement.push(b'x');
            }
            fs::write(
                loose_path(repo, &blob_id),
                compress_bytes(&Object::Blob(replacement).encode()),
            )
            .unwrap();
            let hm = HashMonotone::new();
            assert!(
                !hm.holds(repo),
                "HashMonotone should fail: {}",
                hm.describe_violation(repo)
            );
            assert!(ObjectClosure.holds(repo), "{}", ObjectClosure.describe_violation(repo));
            assert!(RefIntegrity.holds(repo), "{}", RefIntegrity.describe_violation(repo));
            assert!(IndexBlobIntegrity.holds(repo), "{}", IndexBlobIntegrity.describe_violation(repo));
            assert!(TreeSortOrder.holds(repo), "{}", TreeSortOrder.describe_violation(repo));
            delete_loose(repo, &blob_id); // repair
            odb.write(&original).unwrap();
            assert_step(repo, &monotone);

            // --- Mutation 5 (temporal): an object that disappeared since
            // the last checkpoint fails a HashMonotone that remembers it,
            // while a fresh (memoryless) instance still holds.
            let hm = HashMonotone::new();
            hm.checkpoint(repo);
            delete_loose(repo, &tree_id);
            assert!(
                !hm.holds(repo),
                "HashMonotone with memory should fail: {}",
                hm.describe_violation(repo)
            );
            assert!(
                !monotone.holds(repo),
                "persistent HashMonotone should fail: {}",
                monotone.describe_violation(repo)
            );
            assert!(
                HashMonotone::new().holds(repo),
                "{}",
                HashMonotone::new().describe_violation(repo)
            );
            odb.write(&tree_obj).unwrap(); // restore
            assert_step(repo, &monotone);
        }
    }

    // -----------------------------------------------------------------
    // Deterministic edge cases
    // -----------------------------------------------------------------

    #[test]
    fn fresh_repo_satisfies_all_laws() {
        let t = TmpRepo::new();
        assert!(verify_all_laws(&t.repo).is_empty());
        for law in all_laws() {
            assert!(
                law.holds(&t.repo),
                "{}: {}",
                law.name(),
                law.describe_violation(&t.repo)
            );
        }
    }

    #[test]
    fn tree_sort_order_uses_trailing_slash_for_directories() {
        let t = TmpRepo::new();
        let repo = &t.repo;
        let odb = repo.odb();
        let blob = odb.write(&Object::Blob(b"x\n".to_vec())).unwrap();
        let sub = odb
            .write(&Object::Tree(vec![TreeEntry {
                mode: 0o100644,
                name: b"inner".to_vec(),
                id: blob,
            }]))
            .unwrap();

        // Blob "a.txt" sorts before dir "a": "a.txt" < "a/" because
        // '.' (0x2e) < '/' (0x2f). Object::Tree stores exactly this order.
        let sorted = vec![
            TreeEntry { mode: 0o100644, name: b"a.txt".to_vec(), id: blob },
            TreeEntry { mode: 0o40000, name: b"a".to_vec(), id: sub },
        ];
        odb.write(&Object::Tree(sorted)).unwrap();
        assert!(TreeSortOrder.holds(repo), "{}", TreeSortOrder.describe_violation(repo));

        // The same entries stored with the directory first must be rejected.
        let unsorted = vec![
            TreeEntry { mode: 0o40000, name: b"a".to_vec(), id: sub },
            TreeEntry { mode: 0o100644, name: b"a.txt".to_vec(), id: blob },
        ];
        write_loose_raw(repo, &raw_tree_body(&unsorted));
        assert!(
            !TreeSortOrder.holds(repo),
            "TreeSortOrder should fail: {}",
            TreeSortOrder.describe_violation(repo)
        );
    }
}
