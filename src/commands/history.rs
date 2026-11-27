//! History commands: commit, log, branch, tag, revert, reflog, diff, config.

use crate::cli;
use crate::error::{err, Error, Result};
use crate::id::ObjectId;
use crate::object::{CommitObject, Object, Signature};
use crate::refs;
use crate::repo::Repo;
use crate::treebuild;
use crate::util::read_trimmed;
use crate::walk::{self, WalkedCommit};
use crate::worktree;
use std::collections::HashMap;

pub fn commit(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();
    let message = cli::flag_value(args, "-m");
    let amend = cli::has_flag(args, "--amend");
    let index = repo.index()?;
    if index.has_conflicts() {
        return err("cannot commit: unresolved conflicts remain (use 'mgit add')");
    }

    let head = repo.head_commit()?;
    let merge_head_path = repo.gitdir.join("MERGE_HEAD");
    let is_merge = merge_head_path.exists() && !amend;

    // Nothing to commit?
    let tree = treebuild::write_tree_from_index(&odb, &index)?;
    if let (Some(h), false) = (head, amend) {
        if let Object::Commit(c) = odb.read(&h)? {
            if c.tree == tree && !is_merge {
                return err("nothing to commit, working tree clean");
            }
        }
    }
    // Unborn HEAD with an empty index is also nothing to commit.
    if head.is_none() && !amend && !is_merge && index.entries.is_empty() {
        return err("nothing to commit, working tree clean");
    }

    // Parents and author.
    let mut parents: Vec<ObjectId> = Vec::new();
    let mut author = repo.author()?;
    let mut message = match &message {
        Some(m) => {
            let mut m = m.clone();
            if !m.ends_with('\n') {
                m.push('\n');
            }
            m
        }
        None => String::new(),
    };
    if amend {
        let h = head.ok_or_else(|| Error::msg("nothing to amend"))?;
        if let Object::Commit(c) = odb.read(&h)? {
            parents = c.parents.clone();
            author = c.author.clone();
            if message.is_empty() {
                message = c.message.clone();
            }
        } else {
            return err("HEAD is not a commit");
        }
    } else {
        if let Some(h) = head {
            parents.push(h);
        }
        if is_merge {
            parents.push(ObjectId::from_hex(&read_trimmed(&merge_head_path)?)?);
        }
    }
    if message.trim().is_empty() {
        return err("no commit message given (use -m)");
    }

    let committer = repo.committer()?;
    let subject = message.lines().next().unwrap_or("").to_string();
    let is_root = parents.is_empty();
    let reflog_msg = if is_merge {
        format!("commit (merge): {}", subject)
    } else if amend {
        format!("commit (amend): {}", subject)
    } else if is_root {
        format!("commit (initial): {}", subject)
    } else {
        format!("commit: {}", subject)
    };
    let is_root = parents.is_empty();

    let commit_obj = Object::Commit(CommitObject {
        tree,
        parents,
        author: author.clone(),
        committer: committer.clone(),
        message: message.clone(),
    });
    let id = odb.write(&commit_obj)?;

    match refs::head_target(&repo.gitdir)? {
        refs::Head::Branch(b) => {
            refs::update_ref(&repo.gitdir, &b, id, &reflog_msg, &committer)?;
        }
        refs::Head::Detached(_) => {
            refs::set_head_detached(&repo.gitdir, id, &reflog_msg, &committer)?;
        }
    }

    if is_merge {
        let _ = std::fs::remove_file(&merge_head_path);
        let _ = std::fs::remove_file(repo.gitdir.join("MERGE_MSG"));
    }

    let branch_name = refs::current_branch(&repo.gitdir)?.unwrap_or_else(|| "detached".into());
    let root = if is_root {
        " (root-commit)"
    } else {
        ""
    };
    let merge_tag = if is_merge { " (merge)" } else { "" };
    println!("[{}{} {}{}] {}", branch_name, merge_tag, id.short(), root, subject);
    Ok(0)
}

fn subject_of(message: &str) -> String {
    message.lines().next().unwrap_or("").to_string()
}

#[derive(Clone, PartialEq)]
enum DateStyle {
    Default,
    Short,
}

fn format_date(style: &DateStyle, sig: &Signature) -> String {
    match style {
        DateStyle::Default => crate::dates::format_date_medium(sig.time, sig.tz_offset),
        DateStyle::Short => crate::dates::format_date_short(sig.time, sig.tz_offset),
    }
}

fn decoration_str(deco: &Option<HashMap<ObjectId, Vec<String>>>, id: &ObjectId) -> String {
    match deco {
        Some(map) => match map.get(id) {
            Some(labels) if !labels.is_empty() => format!(" ({})", labels.join(", ")),
            _ => String::new(),
        },
        None => String::new(),
    }
}

fn expand_pretty(
    fmt: &str,
    w: &WalkedCommit,
    date_style: &DateStyle,
    deco: &Option<HashMap<ObjectId, Vec<String>>>,
) -> String {
    let mut out = String::new();
    let mut it = fmt.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('h') => out.push_str(&w.id.short()),
            Some('H') => out.push_str(&w.id.to_hex()),
            Some('s') => out.push_str(&subject_of(&w.commit.message)),
            Some('a') => match it.next() {
                Some('n') => out.push_str(&w.commit.author.name),
                Some('e') => out.push_str(&w.commit.author.email),
                Some('d') => out.push_str(&format_date(date_style, &w.commit.author)),
                _ => {}
            },
            Some('c') => match it.next() {
                Some('n') => out.push_str(&w.commit.committer.name),
                Some('e') => out.push_str(&w.commit.committer.email),
                Some('d') => out.push_str(&format_date(date_style, &w.commit.committer)),
                _ => {}
            },
            Some('d') => out.push_str(&decoration_str(deco, &w.id)),
            Some('n') => out.push('\n'),
            Some('%') => out.push('%'),
            other => {
                out.push('%');
                if let Some(o) = other {
                    out.push(o);
                }
            }
        }
    }
    out
}

pub fn log(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();
    let oneline = cli::has_flag(args, "--oneline");
    let all = cli::has_flag(args, "--all");
    let graph = cli::has_flag(args, "--graph");
    let since = cli::flag_value(args, "--since");
    let limit = cli::dash_number(args);
    let pretty = cli::flag_value(args, "--pretty");
    let date_style = match cli::flag_value(args, "--date").as_deref() {
        Some("short") => DateStyle::Short,
        _ => DateStyle::Default,
    };
    let decorate = cli::has_flag(args, "--decorate");
    let revs = cli::positionals(args, &["--since", "--pretty", "--date", "--until"]);

    // git log without revs on an unborn HEAD is fatal (128); --all is not.
    if revs.is_empty() && !all {
        if let refs::Head::Branch(b) = refs::head_target(&repo.gitdir)? {
            if refs::read_ref(&repo.gitdir, &b)?.is_none() {
                return crate::error::fatal(format!(
                    "your current branch '{}' does not have any commits yet",
                    b.trim_start_matches("refs/heads/")
                ));
            }
        }
    }

    let starts = walk::log_starts(&repo, &revs, all)?;
    if starts.is_empty() {
        return Ok(0);
    }
    let mut commits = walk::rev_walk(&odb, &starts, limit)?;
    if let Some(s) = since {
        let tz = now_offset_minutes();
        let cutoff = crate::dates::parse_since(&s, tz)?;
        // git includes commits exactly at the cutoff (>= semantics)
        commits.retain(|c| c.commit.committer.time >= cutoff);
    }
    let deco = if decorate {
        Some(walk::decorations(&repo)?)
    } else {
        None
    };

    if let Some(fmt) = pretty {
        // --pretty=oneline or --pretty=format:...
        if fmt == "oneline" {
            for c in &commits {
                println!(
                    "{} {}{}",
                    c.id.short(),
                    decoration_str(&deco, &c.id),
                    subject_of(&c.commit.message)
                );
            }
            return Ok(0);
        }
        if let Some(f) = fmt.strip_prefix("format:") {
            for c in &commits {
                print!("{}", expand_pretty(f, c, &date_style, &deco));
                println!();
            }
            return Ok(0);
        }
        return err(format!("unsupported --pretty value: {}", fmt));
    }

    if oneline {
        if graph {
            print_graph(&commits, |c| {
                format!(
                    "{} {}{}",
                    c.id.short(),
                    decoration_str(&deco, &c.id),
                    subject_of(&c.commit.message)
                )
            });
        } else {
            for c in &commits {
                println!(
                    "{} {}{}",
                    c.id.short(),
                    decoration_str(&deco, &c.id),
                    subject_of(&c.commit.message)
                );
            }
        }
        return Ok(0);
    }

    // Default medium format.
    let blocks: Vec<String> = commits
        .iter()
        .map(|c| {
            let mut s = String::new();
            s.push_str(&format!("commit {}{}\n", c.id, decoration_str(&deco, &c.id)));
            s.push_str(&format!(
                "Author: {} <{}>\n",
                c.commit.author.name, c.commit.author.email
            ));
            s.push_str(&format!(
                "Date:   {}\n",
                format_date(&date_style, &c.commit.author)
            ));
            s.push('\n');
            for line in c.commit.message.lines() {
                s.push_str("    ");
                s.push_str(line);
                s.push('\n');
            }
            s
        })
        .collect();
    let joined = blocks.join("\n");
    print!("{}", joined);
    Ok(0)
}

fn now_offset_minutes() -> i32 {
    let (_, tz) = crate::systime::now_with_local_offset();
    tz
}

/// Simplified --graph rendering with lanes.
fn print_graph(commits: &[WalkedCommit], render: impl Fn(&WalkedCommit) -> String) {
    let mut lanes: Vec<Option<ObjectId>> = Vec::new();
    for (n, c) in commits.iter().enumerate() {
        let col = match lanes.iter().position(|l| *l == Some(c.id)) {
            Some(i) => i,
            None => {
                lanes.push(Some(c.id));
                lanes.len() - 1
            }
        };
        let mut prefix = String::new();
        for (j, lane) in lanes.iter().enumerate() {
            if j == col {
                prefix.push_str("* ");
            } else if lane.is_some() {
                prefix.push_str("| ");
            }
        }
        println!("{}{}", prefix, render(c));

        // Update lanes: first parent continues in this lane.
        let parents: Vec<ObjectId> = c.commit.parents.clone();
        if parents.is_empty() {
            lanes[col] = None;
        } else {
            lanes[col] = Some(parents[0]);
            for extra in &parents[1..] {
                let mut insert_at = col + 1;
                while insert_at < lanes.len() && lanes[insert_at].is_some() {
                    insert_at += 1;
                }
                if insert_at == lanes.len() {
                    lanes.push(Some(*extra));
                } else {
                    lanes[insert_at] = Some(*extra);
                }
            }
        }
        // Collapse duplicate lanes pointing at the same commit.
        let before = lanes.len();
        let mut seen: Vec<ObjectId> = Vec::new();
        for lane in lanes.iter_mut() {
            if let Some(id) = *lane {
                if seen.contains(&id) {
                    *lane = None;
                } else {
                    seen.push(id);
                }
            }
        }
        lanes.retain(|l| l.is_some());
        // Connector row when lanes converged.
        if lanes.len() < before && n + 1 < commits.len() {
            let mut row: String = lanes.iter().map(|_| "| ").collect();
            row.push('/');
            println!("{}", row.trim_end());
        }
    }
}

pub fn branch(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();

    if cli::has_flag(args, "-d") {
        // delete branches: git's -d
        let names: Vec<String> = cli::positionals(args, &[]);
        for name in &names {
            let refname = format!("refs/heads/{}", name);
            match refs::read_ref(&repo.gitdir, &refname)? {
                Some(id) => {
                    refs::delete_ref(&repo.gitdir, &refname)?;
                    println!("Deleted branch {} (was {}).", name, id);
                }
                None => {
                    eprintln!("error: branch '{}' not found", name);
                    return Ok(1);
                }
            }
        }
        return Ok(0);
    }

    if cli::has_flag(args, "-m") {
        let pos = cli::positionals(args, &[]);
        let (old, new) = match pos.len() {
            1 => {
                let cur = refs::current_branch(&repo.gitdir)?
                    .ok_or_else(|| Error::msg("no current branch to rename"))?;
                (cur, pos[0].clone())
            }
            2 => (pos[0].clone(), pos[1].clone()),
            _ => return err("branch -m: usage: mgit branch -m [<old>] <new>"),
        };
        let old_ref = format!("refs/heads/{}", old);
        let new_ref = format!("refs/heads/{}", new);
        let id = refs::read_ref(&repo.gitdir, &old_ref)?.ok_or_else(|| {
            crate::error::Error::Fatal(format!("no branch named '{}'", old))
        })?;
        if refs::read_ref(&repo.gitdir, &new_ref)?.is_some() {
            return err(format!("a branch named '{}' already exists", new));
        }
        refs::delete_ref(&repo.gitdir, &old_ref)?;
        refs::update_ref(&repo.gitdir, &new_ref, id, &format!("Branch: renamed {} to {}", old, new), &repo.committer()?)?;
        // Move the reflog file too.
        let old_log = repo.gitdir.join("logs").join(&old_ref);
        let new_log = repo.gitdir.join("logs").join(&new_ref);
        if old_log.is_file() {
            if let Some(p) = new_log.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::rename(&old_log, &new_log);
        }
        // Fix HEAD if it pointed at the old branch.
        if let refs::Head::Branch(h) = refs::head_target(&repo.gitdir)? {
            if h == old_ref {
                refs::set_head_branch(&repo.gitdir, &new_ref)?;
            }
        }
        println!("Renamed branch '{}' to '{}'.", old, new);
        return Ok(0);
    }

    let pos = cli::positionals(args, &[]);
    if pos.is_empty() {
        let current = refs::current_branch(&repo.gitdir)?;
        let mut names: Vec<String> = refs::list_refs(&repo.gitdir, "refs/heads")?
            .into_iter()
            .map(|(n, _)| n.trim_start_matches("refs/heads/").to_string())
            .collect();
        names.sort();
        for n in names {
            let marker = if Some(&n) == current.as_ref() {
                "* "
            } else {
                "  "
            };
            println!("{}{}", marker, n);
        }
        return Ok(0);
    }

    // branch <name> [<start>]
    let name = &pos[0];
    let start = pos.get(1).cloned().unwrap_or_else(|| "HEAD".to_string());
    if !refs::valid_branch_name(name) {
        return crate::error::fatal(format!(
            "'{}' is not a valid branch name",
            name
        ));
    }
    let refname = format!("refs/heads/{}", name);
    if refs::read_ref(&repo.gitdir, &refname)?.is_some() {
        return crate::error::fatal(format!("a branch named '{}' already exists", name));
    }
    // On an unborn HEAD git refuses: not a valid object name.
    if repo.head_commit()?.is_none() && pos.len() < 2 {
        return crate::error::fatal("not a valid object name: 'HEAD'");
    }
    let commit = walk::resolve_commit(&repo, &start)?;
    let _ = &odb;
    refs::update_ref(
        &repo.gitdir,
        &refname,
        commit,
        &format!("branch: Created from {}", start),
        &repo.committer()?,
    )?;
    Ok(0)
}

pub fn tag(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let pos = cli::positionals(args, &[]);
    if cli::has_flag(args, "-d") {
        for name in &pos {
            let refname = format!("refs/tags/{}", name);
            let id = refs::read_ref(&repo.gitdir, &refname)?
                .ok_or_else(|| Error::msg(format!("tag '{}' not found", name)))?;
            refs::delete_ref(&repo.gitdir, &refname)?;
            println!("Deleted tag '{}' (was {})", name, id);
        }
        return Ok(0);
    }
    if pos.is_empty() {
        let mut names: Vec<String> = refs::list_refs(&repo.gitdir, "refs/tags")?
            .into_iter()
            .map(|(n, _)| n.trim_start_matches("refs/tags/").to_string())
            .collect();
        names.sort();
        for n in names {
            println!("{}", n);
        }
        return Ok(0);
    }
    let name = &pos[0];
    let rev = pos.get(1).cloned().unwrap_or_else(|| "HEAD".to_string());
    let id = walk::resolve_rev(&repo, &rev)?;
    let refname = format!("refs/tags/{}", name);
    if refs::read_ref(&repo.gitdir, &refname)?.is_some() {
        return crate::error::fatal(format!("tag '{}' already exists", name));
    }
    // Lightweight tag: write the ref directly (no reflog for tags).
    crate::util::atomic_write(&repo.gitdir.join(&refname), format!("{}\n", id).as_bytes())?;
    Ok(0)
}

pub fn revert(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();
    let pos = cli::positionals(args, &[]);
    let rev = pos
        .first()
        .ok_or_else(|| Error::msg("revert: a revision is required"))?;
    let c_id = walk::resolve_commit(&repo, rev)?;
    let commit = match odb.read(&c_id)? {
        Object::Commit(c) => c,
        other => {
            return err(format!(
                "expected commit but found {}",
                other.kind().as_str()
            ))
        }
    };
    let parent = commit
        .parents
        .first()
        .copied()
        .ok_or_else(|| Error::msg("cannot revert a root commit"))?;
    let parent_tree = treebuild::commit_tree(&odb, &parent)?;

    let mut index = repo.index()?;
    let conflicts = crate::merge::merge_for_cherry_pick(
        &repo,
        Some(commit.tree),
        parent_tree,
        &format!("parent of {}", rev),
        &mut index,
    )?;
    index.write(&repo.gitdir)?;

    if !conflicts.is_empty() {
        crate::util::atomic_write(&repo.gitdir.join("REVERT_HEAD"), format!("{}\n", c_id).as_bytes())?;
        for path in &conflicts {
            println!(
                "CONFLICT (content): Merge conflict in {}",
                String::from_utf8_lossy(path)
            );
        }
        println!("error: could not revert {}... {}", c_id.short(), subject_of(&commit.message));
        println!("hint: after resolving the conflicts, mark them with 'mgit add <path>'");
        println!("hint: and then run 'mgit commit'");
        return Ok(1);
    }

    // Auto-commit the revert.
    let tree = treebuild::write_tree_from_index(&odb, &index)?;
    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::msg("no HEAD commit"))?;
    let author = repo.author()?;
    let committer = repo.committer()?;
    let message = format!(
        "Revert \"{}\"\n\nThis reverts commit {}.\n",
        subject_of(&commit.message),
        c_id
    );
    let subject = subject_of(&message);
    let id = odb.write(&Object::Commit(CommitObject {
        tree,
        parents: vec![head],
        author,
        committer: committer.clone(),
        message,
    }))?;
    if let refs::Head::Branch(b) = refs::head_target(&repo.gitdir)? {
        refs::update_ref(&repo.gitdir, &b, id, &format!("revert: {}", subject), &committer)?;
    }
    println!("[{} {}] {}", refs::current_branch(&repo.gitdir)?.unwrap_or_default(), id.short(), subject);
    Ok(0)
}

pub fn reflog(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    // git reflog exists <ref>: exit 0 when the reflog exists, else 1
    if let Some(rest) = args.iter().position(|a| a == "exists") {
        let target = args.get(rest + 1).cloned().unwrap_or_default();
        let full = if target.starts_with("refs/") {
            target.clone()
        } else {
            format!("refs/heads/{}", target)
        };
        let p = repo.gitdir.join("logs").join(&full);
        return Ok(if p.is_file() { 0 } else { 1 });
    }
    // mgit reflog expire --expire=now --all
    if cli::has_flag(args, "expire") {
        // explicit HEAD on an unborn branch: git's reflog errors (255)
        if args.iter().any(|a| a == "HEAD") {
            if let refs::Head::Branch(b) = refs::head_target(&repo.gitdir)? {
                if refs::read_ref(&repo.gitdir, &b)?.is_none() {
                    eprintln!("error: HEAD points nowhere!");
                    return Ok(255);
                }
            }
        }
        return {
            refs::expire_all_reflogs(&repo.gitdir)?;
            Ok(0)
        };
    }
    // git reflog requires HEAD to resolve: unborn branch is fatal 128,
    // a detached HEAD pointing nowhere is an error (255)
    match refs::head_target(&repo.gitdir)? {
        refs::Head::Branch(b) => {
            if refs::read_ref(&repo.gitdir, &b)?.is_none() {
                return crate::error::fatal(format!(
                    "ambiguous argument '{}': unknown revision or path not in the working tree",
                    b
                ));
            }
        }
        refs::Head::Detached(id) => {
            if !repo.odb().exists(&id) {
                eprintln!("error: HEAD points nowhere!");
                return Ok(255);
            }
        }
    }
    let path = repo.gitdir.join("logs").join("HEAD");
    if !path.is_file() {
        // git exits 1 when the reflog is empty
        return Ok(1);
    }
    let text = std::fs::read_to_string(&path)?;
    let entries: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    for (i, line) in entries.iter().rev().enumerate() {
        // <old> <new> <sig>\t<message>
        let (meta, msg) = match line.split_once('\t') {
            Some((m, r)) => (m, r),
            None => (line.as_ref(), ""),
        };
        let mut parts = meta.split_whitespace();
        let _old = parts.next();
        let new = parts.next().unwrap_or("");
        let short = if new.len() >= 7 { &new[..7] } else { new };
        println!("{} HEAD@{{{}}}: {}", short, i, msg);
    }
    Ok(0)
}

pub fn diff(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let odb = repo.odb();
    let pos = cli::positionals(args, &[]);
    let workdir = repo.workdir()?.to_path_buf();

    match pos.len() {
        0 => {
            // worktree vs index
            let index = repo.index()?;
            for e in &index.entries {
                if e.stage != 0 {
                    continue;
                }
                let old = match odb.read(&e.id)? {
                    Object::Blob(d) => d,
                    _ => continue,
                };
                let new = match worktree::read_file_content(&workdir, &e.path)? {
                    Some(c) => c,
                    None => continue, // deletion shows only with explicit revs
                };
                if new == old {
                    continue;
                }
                print_file_diff(&e.path, &old, &new);
            }
            Ok(0)
        }
        1 => {
            // rev vs worktree
            let commit = walk::resolve_commit(&repo, &pos[0])?;
            let flat = treebuild::flatten_commit(&odb, &commit)?;
            for (path, _mode, id) in &flat {
                let old = match odb.read(id)? {
                    Object::Blob(d) => d,
                    _ => continue,
                };
                let new = worktree::read_file_content(&workdir, path)?;
                match new {
                    Some(n) if n != old => print_file_diff(path, &old, &n),
                    None => print_file_diff(path, &old, b""),
                    _ => {}
                }
            }
            Ok(0)
        }
        2 => {
            // rev vs rev
            let a = walk::resolve_commit(&repo, &pos[0])?;
            let b = walk::resolve_commit(&repo, &pos[1])?;
            let flat_a = treebuild::flatten_commit(&odb, &a)?;
            let flat_b = treebuild::flatten_commit(&odb, &b)?;
            let changes = crate::diff::flat_changes(&flat_a, &flat_b);
            for (path, change) in changes {
                let old = match flat_a.iter().find(|(p, ..)| *p == path) {
                    Some((_, _, id)) => match odb.read(id)? {
                        Object::Blob(d) => d,
                        _ => Vec::new(),
                    },
                    None => Vec::new(),
                };
                let new = match flat_b.iter().find(|(p, ..)| *p == path) {
                    Some((_, _, id)) => match odb.read(id)? {
                        Object::Blob(d) => d,
                        _ => Vec::new(),
                    },
                    None => Vec::new(),
                };
                let _ = change;
                print_file_diff(&path, &old, &new);
            }
            Ok(0)
        }
        _ => err("diff: too many arguments"),
    }
}

fn print_file_diff(path: &[u8], old: &[u8], new: &[u8]) {
    let p = String::from_utf8_lossy(path);
    println!("diff --git a/{} b/{}", p, p);
    println!("--- a/{}", p);
    println!("+++ b/{}", p);
    let rows = crate::diff::unified(old, new);
    if rows.is_empty() {
        return;
    }
    // Group contiguous changed rows into hunks.
    let mut i = 0usize;
    let mut base_no = 0usize;
    let mut new_no = 0usize;
    let mut hunk_start_base = 0usize;
    let mut hunk_start_new = 0usize;
    let mut hunk_rows: Vec<(char, Vec<u8>)> = Vec::new();
    let mut in_hunk = false;
    let flush = |rows: &Vec<(char, Vec<u8>)>, sb: usize, sn: usize| {
        if rows.is_empty() {
            return;
        }
        let base_count = rows.iter().filter(|(c, _)| *c != '+').count();
        let new_count = rows.iter().filter(|(c, _)| *c != '-').count();
        println!("@@ -{},{} +{},{} @@", sb + 1, base_count, sn + 1, new_count);
        for (c, line) in rows {
            println!("{}{}", c, String::from_utf8_lossy(line));
        }
    };
    while i < rows.len() {
        let (c, ref line) = rows[i];
        if c != ' ' {
            if !in_hunk {
                hunk_start_base = base_no;
                hunk_start_new = new_no;
                hunk_rows.clear();
                in_hunk = true;
            }
            hunk_rows.push((c, line.clone()));
        } else if in_hunk {
            // include a single context line, then close
            hunk_rows.push((c, line.clone()));
            flush(&hunk_rows, hunk_start_base, hunk_start_new);
            hunk_rows.clear();
            in_hunk = false;
        }
        if c != '+' {
            base_no += 1;
        }
        if c != '-' {
            new_no += 1;
        }
        i += 1;
    }
    if in_hunk {
        flush(&hunk_rows, hunk_start_base, hunk_start_new);
    }
}

pub fn config_cmd(args: &[String]) -> Result<i32> {
    let repo = Repo::discover()?;
    let get = cli::has_flag(args, "--get");
    let pos = cli::positionals(args, &[]);
    // old-style subcommands: config set <key> <value> / config unset <key>
    let pos = if pos.first().map(|s| s.as_str()) == Some("set") {
        let mut p = pos.clone();
        p.remove(0);
        p
    } else {
        pos
    };
    let unset = pos.first().map(|s| s.as_str()) == Some("unset");
    let pos = if unset {
        let mut p = pos.clone();
        p.remove(0);
        p
    } else {
        pos
    };
    let key = pos
        .first()
        .ok_or_else(|| Error::msg("config: a key is required"))?;
    let (section, subsection, name) = {
        // git config keys: a.b -> section a, key b; a.b.c and
        // a.b.c.d -> section a, subsection (dots allowed), last part key
        let parts: Vec<&str> = key.split('.').collect();
        match parts.len() {
            2 => (parts[0].to_string(), None, parts[1].to_string()),
            n if n >= 3 => (
                parts[0].to_string(),
                Some(parts[1..n - 1].join(".")),
                parts[n - 1].to_string(),
            ),
            _ => return err(format!("config: invalid key '{}'", key)),
        }
    };
    let mut cfg = repo.config()?;
    if pos.len() >= 2 || (!get && pos.len() == 2) {
        let value = &pos[1];
        cfg.set(&section, subsection.as_deref(), &name, value);
        cfg.write(&repo.gitdir.join("config"))?;
        return Ok(0);
    }
    if unset {
        if cfg.remove(&section, subsection.as_deref(), &name) {
            cfg.write(&repo.gitdir.join("config"))?;
        }
        return Ok(0);
    }
    match cfg.get(&section, subsection.as_deref(), &name) {
        Some(v) => {
            println!("{}", v);
            Ok(0)
        }
        None => err(format!("config: '{}' is not set", key)),
    }
}
