//! merge and rebase commands.

use crate::cli;
use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::object::{CommitObject, Object};
use crate::refs;
use crate::repo::Repo;
use crate::treebuild;
use crate::walk;
use crate::worktree;

fn ensure_newline(m: &str) -> String {
    let mut m = m.to_string();
    if !m.ends_with('\n') {
        m.push('\n');
    }
    m
}

/// git's default merge message: "Merge branch 'X'", with " into <branch>"
/// unless the current branch is master or main.
fn merge_msg_default(repo: &Repo, label: &str) -> String {
    let cur = refs::current_branch(&repo.gitdir).unwrap_or(None);
    match cur.as_deref() {
        Some(b) if b != "main" && b != "master" => {
            format!("Merge branch '{}' into {}\n", label, b)
        }
        _ => format!("Merge branch '{}'\n", label),
    }
}

fn merge_msg_for(rev: &str, custom: Option<String>) -> String {
    match custom {
        Some(c) => ensure_newline(&c),
        None => format!("Merge branch '{}'\n", rev),
    }
}

/// The merge engine used by both `merge` and `pull`.
pub fn merge_into_head(
    repo: &Repo,
    theirs: ObjectId,
    label: &str,
    message: Option<String>,
) -> Result<i32> {
    let odb = repo.odb();
    let ours = repo
        .head_commit()?
        .ok_or_else(|| Error::msg("merge: no HEAD commit"))?;
    if ours == theirs {
        println!("Already up to date.");
        return Ok(0);
    }
    if walk::is_ancestor(&odb, &theirs, &ours)? {
        println!("Already up to date.");
        return Ok(0);
    }

    // Fast-forward?
    if walk::is_ancestor(&odb, &ours, &theirs)? {
        let mut index = repo.index()?;
        worktree::checkout_tree(repo, &theirs, &mut index)?;
        index.write(&repo.gitdir)?;
        let committer = repo.committer()?;
        match refs::head_target(&repo.gitdir)? {
            refs::Head::Branch(b) => {
                refs::update_ref(
                    &repo.gitdir,
                    &b,
                    theirs,
                    &format!("merge {}: Fast-forward", label),
                    &committer,
                )?;
                println!("Updating {}..{}", ours.short(), theirs.short());
            }
            refs::Head::Detached(_) => {
                refs::set_head_detached(
                    &repo.gitdir,
                    theirs,
                    &format!("merge {}: Fast-forward", label),
                    &committer,
                )?;
            }
        }
        println!("Fast-forward");
        return Ok(0);
    }

    // Three-way merge.
    let mut index = repo.index()?;
    let conflicts = crate::merge::merge_trees(repo, &ours, &theirs, label, &mut index)?;
    index.write(&repo.gitdir)?;

    if conflicts.is_empty() {
        let tree = treebuild::write_tree_from_index(&odb, &index)?;
        let author = repo.author()?;
        let committer = repo.committer()?;
        let message = match message {
            Some(m) => ensure_newline(&m),
            None => merge_msg_default(repo, label),
        };
        let commit_obj = Object::Commit(CommitObject {
            tree,
            parents: vec![ours, theirs],
            author,
            committer: committer.clone(),
            message: message.clone(),
        });
        let id = odb.write(&commit_obj)?;
        let subject = message.lines().next().unwrap_or("").to_string();
        match refs::head_target(&repo.gitdir)? {
            refs::Head::Branch(b) => {
                refs::update_ref(
                    &repo.gitdir,
                    &b,
                    id,
                    &format!("merge {}: Merge made by the recursive strategy", label),
                    &committer,
                )?;
            }
            refs::Head::Detached(_) => {
                refs::set_head_detached(
                    &repo.gitdir,
                    id,
                    &format!("merge {}: Merge made by the recursive strategy", label),
                    &committer,
                )?;
            }
        }
        println!("Merge made by the recursive strategy.");
        let _ = subject;
        return Ok(0);
    }

    // Conflict state.
    crate::util::atomic_write(&repo.gitdir.join("MERGE_HEAD"), format!("{}\n", theirs).as_bytes())?;
    let default_msg = merge_msg_for(label, message.clone());
    crate::util::atomic_write(
        &repo.gitdir.join("MERGE_MSG"),
        default_msg.as_bytes(),
    )?;
    for path in &conflicts {
        println!(
            "CONFLICT (content): Merge conflict in {}",
            String::from_utf8_lossy(path)
        );
    }
    println!("Automatic merge failed; fix conflicts and then commit the result.");
    Ok(1)
}

pub fn merge(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let message = cli::flag_value(args, "-m");
    let pos = cli::positionals(args, &["-m"]);
    let rev = pos
        .first()
        .ok_or_else(|| Error::msg("merge: a revision is required"))?;
    // Unknown merge source is a soft error in git (exit 1).
    let theirs = match walk::resolve_commit(&repo, rev) {
        Ok(t) => t,
        Err(_) => {
            eprintln!("merge: {} - not something we can merge", rev);
            return Ok(1);
        }
    };
    merge_into_head(&repo, theirs, rev, message)
}

// ---- rebase ----

fn state_dir(repo: &Repo) -> std::path::PathBuf {
    repo.gitdir.join("rebase-merge")
}

fn write_state(repo: &Repo, onto: ObjectId, head_name: &str, remaining: &[ObjectId], orig_head: ObjectId) -> Result<()> {
    // Crash-safe: build the state in a temp dir, then swap it in atomically.
    // A crash mid-write leaves at most a stale temp dir, never a half-written
    // rebase-merge state.
    let dir = state_dir(repo);
    let tmp = repo.gitdir.join("rebase-merge.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    crate::util::atomic_write(&tmp.join("onto"), format!("{}\n", onto).as_bytes())?;
    crate::util::atomic_write(&tmp.join("head-name"), format!("{}\n", head_name).as_bytes())?;
    crate::util::atomic_write(&tmp.join("orig-head"), format!("{}\n", orig_head).as_bytes())?;
    let rem: String = remaining
        .iter()
        .map(|id| format!("{}\n", id))
        .collect();
    crate::util::atomic_write(&tmp.join("remaining"), rem.as_bytes())?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&tmp, &dir)?;
    Ok(())
}

fn read_state(repo: &Repo) -> Result<Option<(ObjectId, String, Vec<ObjectId>, ObjectId)>> {
    let dir = state_dir(repo);
    if !dir.is_dir() {
        return Ok(None);
    }
    let onto = ObjectId::from_hex(&crate::util::read_trimmed(&dir.join("onto"))?)?;
    let head_name = crate::util::read_trimmed(&dir.join("head-name"))?;
    let orig_head = ObjectId::from_hex(&crate::util::read_trimmed(&dir.join("orig-head"))?)?;
    let remaining = crate::util::read_trimmed(&dir.join("remaining"))?
        .lines()
        .filter(|l| !l.is_empty())
        .map(ObjectId::from_hex)
        .collect::<Result<Vec<_>>>()?;
    Ok(Some((onto, head_name, remaining, orig_head)))
}

fn clear_state(repo: &Repo) -> Result<()> {
    let dir = state_dir(repo);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

fn save_stopped(repo: &Repo, author: &crate::object::Signature, message: &str) -> Result<()> {
    let dir = state_dir(repo);
    std::fs::create_dir_all(&dir)?;
    crate::util::atomic_write(&dir.join("stopped-author"), author.format().as_bytes())?;
    crate::util::atomic_write(&dir.join("stopped-msg"), message.as_bytes())?;
    Ok(())
}

fn update_head_ref(repo: &Repo, id: ObjectId, reflog: &str) -> Result<()> {
    let committer = repo.committer()?;
    match refs::head_target(&repo.gitdir)? {
        refs::Head::Branch(b) => {
            refs::update_ref(&repo.gitdir, &b, id, reflog, &committer)?;
        }
        refs::Head::Detached(_) => {
            refs::set_head_detached(&repo.gitdir, id, reflog, &committer)?;
        }
    }
    Ok(())
}

/// Replay one commit onto HEAD. Returns true when clean, false on conflict.
fn replay_commit(repo: &Repo, c_id: &ObjectId) -> Result<bool> {
    let odb = repo.odb();
    let commit = match odb.read(c_id)? {
        Object::Commit(c) => c,
        other => {
            return err(format!(
                "expected commit but found {}",
                other.kind().as_str()
            ))
        }
    };
    let parent_tree = match commit.parents.first() {
        Some(p) => Some(treebuild::commit_tree(&odb, p)?),
        None => None,
    };
    let mut index = repo.index()?;
    let conflicts = crate::merge::merge_for_cherry_pick(
        repo,
        parent_tree,
        commit.tree,
        &commit
            .message
            .lines()
            .next()
            .unwrap_or("")
            .to_string(),
        &mut index,
    )?;
    index.write(&repo.gitdir)?;

    if !conflicts.is_empty() {
        save_stopped(repo, &commit.author, &commit.message)?;
        for path in &conflicts {
            println!(
                "CONFLICT (content): Merge conflict in {}",
                String::from_utf8_lossy(path)
            );
        }
        println!("error: could not apply {}... {}", c_id.short(), commit.message.lines().next().unwrap_or(""));
        println!("hint: resolve the conflicts, then run 'mgit rebase --continue'");
        return Ok(false);
    }

    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::msg("rebase: no HEAD commit"))?;
    let head_tree = treebuild::commit_tree(&odb, &head)?;
    let tree = treebuild::write_tree_from_index(&odb, &index)?;
    if tree == head_tree {
        // The pick became empty (e.g., conflict resolved to the upstream
        // version): git drops such commits during rebase.
        println!(
            "dropping {} {} -- patch contents already upstream",
            c_id.short(),
            commit.message.lines().next().unwrap_or("")
        );
        return Ok(true);
    }
    let committer = repo.committer()?;
    let subject = commit.message.lines().next().unwrap_or("").to_string();
    let new_commit = Object::Commit(CommitObject {
        tree,
        parents: vec![head],
        author: commit.author.clone(),
        committer,
        message: commit.message.clone(),
    });
    let id = odb.write(&new_commit)?;
    update_head_ref(repo, id, &format!("rebase (pick): {}", subject))?;
    Ok(true)
}

pub fn rebase(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();

    // rebase --abort on missing state is fatal too
    if cli::has_flag(args, "--abort") {
        if !state_dir(&repo).is_dir() {
            return crate::error::fatal("no rebase in progress");
        }
        return rebase_abort(&repo);
    }

    if cli::has_flag(args, "--continue") {
        return rebase_continue(&repo);
    }

    // Refuse to start over an in-progress rebase, like git.
    if state_dir(&repo).is_dir() {
        return crate::error::fatal(
            "It seems that there is already a rebase-merge directory, and \
             I wonder if you are in the middle of another rebase. If that is \
             the case, please run 'mgit rebase --abort' or 'mgit rebase \
             --continue' first.",
        );
    }

    let pos = cli::positionals(args, &[]);
    let upstream_rev = pos
        .first()
        .ok_or_else(|| Error::msg("rebase: an upstream is required"))?;
    let upstream = walk::resolve_commit(&repo, upstream_rev)?;
    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::msg("rebase: no HEAD commit"))?;
    let head_name = match refs::head_target(&repo.gitdir)? {
        refs::Head::Branch(b) => b,
        refs::Head::Detached(_) => "detached".to_string(),
    };

    // Commits to replay: ancestors of head not reachable from upstream.
    // Merge commits are skipped (git rebase linearizes by default).
    let upstream_ancestors: std::collections::HashSet<ObjectId> =
        walk::rev_walk(&odb, &[upstream], None)?
            .into_iter()
            .map(|w| w.id)
            .collect();
    let head_chain = walk::rev_walk(&odb, &[head], None)?;
    let to_replay: Vec<ObjectId> = head_chain
        .iter()
        .filter(|w| {
            !upstream_ancestors.contains(&w.id) && w.commit.parents.len() <= 1
        })
        .map(|w| w.id)
        .collect();
    // Walk order is newest first; replay oldest first.
    let mut order: Vec<ObjectId> = to_replay;
    order.reverse();

    if order.is_empty() {
        if walk::is_ancestor(&odb, &head, &upstream)? {
            // Fast-forward the branch to upstream.
            let mut index = repo.index()?;
            worktree::checkout_tree(&repo, &upstream, &mut index)?;
            index.write(&repo.gitdir)?;
            update_head_ref(&repo, upstream, &format!("rebase finished: {} onto {}", head_name, upstream_rev))?;
            println!("Successfully rebased and updated {}.", head_name);
        } else {
            println!("Current branch {} is up to date.", head_name);
        }
        return Ok(0);
    }

    write_state(&repo, upstream, &head_name, &order, head)?;

    // Detach HEAD at upstream, like git: the branch ref only moves at the end.
    let mut index = repo.index()?;
    worktree::checkout_tree(&repo, &upstream, &mut index)?;
    index.write(&repo.gitdir)?;
    let committer = repo.committer()?;
    refs::set_head_detached(
        &repo.gitdir,
        upstream,
        &format!("rebase (start): checkout {}", upstream_rev),
        &committer,
    )?;

    replay_remaining(&repo)
}

fn replay_remaining(repo: &Repo) -> Result<i32> {
    loop {
        let (onto, head_name, remaining, _orig) = match read_state(repo)? {
            Some(s) => s,
            None => return err("no rebase in progress"),
        };
        let _ = onto;
        if remaining.is_empty() {
            clear_state(repo)?;
            // Move the branch to the final commit and re-attach HEAD.
            if head_name != "detached" {
                let final_commit = repo
                    .head_commit()?
                    .ok_or_else(|| Error::msg("rebase: no HEAD commit"))?;
                let committer = repo.committer()?;
                refs::update_ref(
                    &repo.gitdir,
                    &head_name,
                    final_commit,
                    &format!("rebase finished: {} onto {}", head_name, final_commit),
                    &committer,
                )?;
                // HEAD reflog entry, like git's rebase finish
                refs::log_entry(
                    &repo.gitdir,
                    "HEAD",
                    Some(final_commit),
                    final_commit,
                    &format!("rebase (finish): returning to {}", head_name),
                    &committer,
                );
                refs::set_head_branch(&repo.gitdir, &head_name)?;
            }
            println!("Successfully rebased and updated {}.", head_name);
            return Ok(0);
        }
        let next = remaining[0];
        let rest: Vec<ObjectId> = remaining[1..].to_vec();
        // update the remaining list BEFORE attempting (replay may stop)
        let dir = state_dir(repo);
        let rem: String = rest.iter().map(|id| format!("{}\n", id)).collect();
        crate::util::atomic_write(&dir.join("remaining"), rem.as_bytes())?;
        if !replay_commit(repo, &next)? {
            return Ok(1);
        }
    }
}

/// Abort an in-progress rebase: move the branch back to orig-head,
/// restore the worktree, remove the state.
fn rebase_abort(repo: &Repo) -> Result<i32> {
    let dir = state_dir(repo);
    if !dir.is_dir() {
        return crate::error::fatal("no rebase in progress");
    }
    let orig = crate::util::read_trimmed(&dir.join("orig-head"))?;
    let orig = ObjectId::from_hex(&orig)?;
    let head_name = crate::util::read_trimmed(&dir.join("head-name"))?;
    let committer = repo.committer()?;
    if head_name != "detached" {
        refs::update_ref(
            &repo.gitdir,
            &head_name,
            orig,
            &format!("rebase aborted"),
            &committer,
        )?;
        let mut index = repo.index()?;
        crate::worktree::checkout_tree(repo, &orig, &mut index)?;
        index.write(&repo.gitdir)?;
        refs::set_head_branch(&repo.gitdir, &head_name)?;
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(repo.gitdir.join("rebase-merge.tmp"));
    println!("Successfully rebased and updated {}.", head_name);
    Ok(0)
}

fn rebase_continue(repo: &Repo) -> Result<i32> {
    let dir = state_dir(repo);
    if !dir.is_dir() {
        return crate::error::fatal("no rebase in progress");
    }
    // A stopped commit needs to be committed from the resolved index.
    let stopped_author = dir.join("stopped-author");
    if stopped_author.is_file() {
        let index = repo.index()?;
        if index.has_conflicts() {
            return err("rebase: unresolved conflicts remain (use 'mgit add <path>')");
        }
        let author = crate::object::Signature::parse(&crate::util::read_trimmed(&stopped_author)?)?;
        let message = std::fs::read_to_string(dir.join("stopped-msg"))?;
        let odb = repo.odb();
        let tree = treebuild::write_tree_from_index(&odb, &index)?;
        let head = repo
            .head_commit()?
            .ok_or_else(|| Error::msg("rebase: no HEAD commit"))?;
        let head_tree = treebuild::commit_tree(&odb, &head)?;
        if tree == head_tree {
            // Conflict resolved to the upstream content: empty pick, drop it.
            let _ = std::fs::remove_file(&stopped_author);
            let _ = std::fs::remove_file(dir.join("stopped-msg"));
            return replay_remaining(repo);
        }
        let committer = repo.committer()?;
        let subject = message.lines().next().unwrap_or("").to_string();
        let new_commit = Object::Commit(CommitObject {
            tree,
            parents: vec![head],
            author,
            committer,
            message,
        });
        let id = odb.write(&new_commit)?;
        update_head_ref(repo, id, &format!("rebase (continue): {}", subject))?;
        let _ = std::fs::remove_file(&stopped_author);
        let _ = std::fs::remove_file(dir.join("stopped-msg"));
    }
    replay_remaining(repo)
}
