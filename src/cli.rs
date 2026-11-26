//! Command dispatch and small argument-parsing helpers.

use crate::commands;
use crate::error::{err, Result};

pub fn run(args: &[String]) -> Result<i32> {
    if args.is_empty() {
        print_usage();
        return Ok(1);
    }
    let cmd = args[0].as_str();
    let rest = &args[1..];
    match cmd {
        "init" => commands::plumbing::init(rest),
        "hash-object" => commands::plumbing::hash_object(rest),
        "cat-file" => commands::plumbing::cat_file(rest),
        "ls-tree" => commands::plumbing::ls_tree(rest),
        "ls-files" => commands::plumbing::ls_files(rest),
        "gc" => commands::plumbing::gc(rest),
        "add" => commands::worktree_cmd::add(rest),
        "rm" => commands::worktree_cmd::rm(rest),
        "mv" => commands::worktree_cmd::mv(rest),
        "status" => commands::worktree_cmd::status(rest),
        "checkout" => commands::worktree_cmd::checkout(rest),
        "reset" => commands::worktree_cmd::reset(rest),
        "commit" => commands::history::commit(rest),
        "log" => commands::history::log(rest),
        "branch" => commands::history::branch(rest),
        "tag" => commands::history::tag(rest),
        "revert" => commands::history::revert(rest),
        "reflog" => commands::history::reflog(rest),
        "diff" => commands::history::diff(rest),
        "config" => commands::history::config_cmd(rest),
        "merge" => commands::mergecmd::merge(rest),
        "rebase" => commands::mergecmd::rebase(rest),
        "clone" => commands::remote::clone(rest),
        "remote" => commands::remote::remote(rest),
        "fetch" => commands::remote::fetch(rest),
        "push" => commands::remote::push(rest),
        "pull" => commands::remote::pull(rest),
        "version" | "--version" => {
            println!("mgit version 0.1.0 (mini git in Rust)");
            Ok(0)
        }
        "help" | "--help" | "-h" => {
            print_usage();
            Ok(0)
        }
        _ => err(format!("unknown command: {} (see 'mgit help')", cmd)),
    }
}

fn print_usage() {
    println!("mgit: a miniature git in Rust");
    println!();
    println!("usage: mgit <command> [<args>]");
    println!();
    println!("repository commands:");
    println!("  init [-b <branch>] [--bare] [<dir>]   create a repository");
    println!("  add <path>...                         stage changes");
    println!("  commit -m <msg> [--amend]             record a snapshot");
    println!("  log [--oneline] [-<n>] [--all] [--graph] [--since=..] [--pretty=..] [--date=..] [<rev>...]");
    println!("  status [--porcelain]                  show working tree status");
    println!("  branch [<name>] [-m <old> <new>]      list or manage branches");
    println!("  tag [<name> [<rev>]]                  list or create tags");
    println!("  checkout <rev> | -b <name> | -- <path>... | --ours/--theirs <path>");
    println!("  reset [--hard|--soft] [<rev>] [<path>...]");
    println!("  revert <rev>                          undo a commit");
    println!("  merge <rev>                           join histories");
    println!("  rebase <upstream> | --continue        replay commits");
    println!("  mv <src> <dst> | rm <path>            move/remove tracked files");
    println!("  diff [<rev> [<rev>]]                  show changes");
    println!("  reflog [expire --expire=now --all]    show/drop reflogs");
    println!("  gc [--prune=now]                      remove unreachable objects");
    println!();
    println!("remote commands:");
    println!("  clone <src> [<dst>] [--bare]          copy a repository");
    println!("  remote [-v | add <name> <url>]        manage remotes");
    println!("  fetch [<remote>]                      download objects and refs");
    println!("  pull [<remote> [<branch>]]            fetch and merge");
    println!("  push [<remote> [<ref>...]]            update a remote");
    println!();
    println!("plumbing:");
    println!("  hash-object <file> [-w]               compute an object id");
    println!("  cat-file (-t|-p) <object>             inspect an object");
    println!("  ls-tree [-r] <rev>                    list a tree");
    println!("  ls-files                              list the index");
    println!("  config <key> [<value>]                read/write config");
}

pub fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// Value of `--name value` or `--name=value`.
pub fn flag_value(args: &[String], name: &str) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        if a == name {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = a.strip_prefix(&format!("{}=", name)) {
            return Some(rest.to_string());
        }
    }
    None
}

/// Positional arguments: skips option tokens and their values, stops at "--".
pub fn positionals(args: &[String], value_flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            break;
        }
        if a.starts_with('-') && a.len() > 1 {
            let consumes_value = value_flags.iter().any(|f| {
                a == *f || a.starts_with(&format!("{}=", f)) || {
                    // "-m" style short flags consume the next token
                    a.len() == f.len() && a == *f
                }
            });
            let has_inline = a.contains('=');
            if consumes_value {
                i += if has_inline { 1 } else { 2 };
                continue;
            }
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

/// Arguments after the "--" separator.
pub fn after_dashdash(args: &[String]) -> Vec<String> {
    match args.iter().position(|a| a == "--") {
        Some(i) => args[i + 1..].to_vec(),
        None => Vec::new(),
    }
}

/// The -N option (e.g. log -2), or -n <N>.
pub fn dash_number(args: &[String]) -> Option<usize> {
    for (i, a) in args.iter().enumerate() {
        if a == "-n" {
            if let Some(v) = args.get(i + 1) {
                if let Ok(n) = v.parse() {
                    return Some(n);
                }
            }
        }
        if a.len() > 1 && a.starts_with('-') && a[1..].bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = a[1..].parse() {
                return Some(n);
            }
        }
    }
    None
}
