//! End-to-end test: replays the exercise flow from documentation.md of
//! Jakisheff/git (sections 1-11) using the mgit binary, then verifies the
//! result with the real git binary: fsck --strict, log and status output.

use std::path::{Path, PathBuf};
use std::process::Command;

fn mgit() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mgit"));
    c.env("GIT_AUTHOR_NAME", "Test Runner")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test Runner")
        .env("GIT_COMMITTER_EMAIL", "test@example.com");
    c
}

fn git() -> Command {
    Command::new("git")
}

/// Run mgit in `dir`, with a fresh increasing timestamp for deterministic
/// commit ordering. Fails the test with output on nonzero exit unless
/// `allow_failure` is set.
struct Clock {
    t: i64,
}

impl Clock {
    fn new() -> Clock {
        Clock {
            t: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64
                + 3600,
        }
    }

    fn next(&mut self) -> i64 {
        self.t += 1;
        self.t
    }
}

fn run_in(dir: &Path, cmd: &mut Command, clock: &mut Clock, allow_failure: bool) -> String {
    cmd.current_dir(dir)
        .env("GIT_AUTHOR_DATE", format!("{} +0500", clock.next()))
        .env("GIT_COMMITTER_DATE", format!("{} +0500", clock.next()));
    let out = cmd.output().expect("failed to run command");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() && !allow_failure {
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        panic!(
            "command failed ({}): mgit {} in {}\n{}",
            out.status,
            args.join(" "),
            dir.display(),
            text
        );
    }
    text
}

fn workdir() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static DIR_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = DIR_SEQ.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let d = std::env::temp_dir().join(format!(
        "mgit-test-{}-{}-{}",
        std::process::id(),
        nanos,
        seq
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, content).unwrap();
}

fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap()
}

/// git fsck --strict must pass in the repo.
fn assert_fsck(dir: &Path) {
    let out = git().current_dir(dir).arg("fsck").arg("--strict").output().unwrap();
    let text = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success() && text.is_empty(),
        "git fsck --strict failed in {}:\n{}",
        dir.display(),
        text
    );
}

/// mgit log and git log must produce identical output.
fn assert_log_matches(dir: &Path, extra: &[&str]) {
    let ours = mgit()
        .current_dir(dir)
        .arg("log")
        .arg("--oneline")
        .args(extra)
        .output()
        .unwrap();
    let theirs = git()
        .current_dir(dir)
        .arg("log")
        .arg("--oneline")
        .args(extra)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ours.stdout),
        String::from_utf8_lossy(&theirs.stdout),
        "mgit log and git log differ in {} (args {:?})",
        dir.display(),
        extra
    );
}

/// mgit status --porcelain and git status --porcelain must match; the tree
/// must be clean when `expect_clean`.
fn assert_status_matches(dir: &Path, expect_clean: bool) {
    let ours = mgit()
        .current_dir(dir)
        .arg("status")
        .arg("--porcelain")
        .output()
        .unwrap();
    let theirs = git()
        .current_dir(dir)
        .arg("status")
        .arg("--porcelain")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ours.stdout),
        String::from_utf8_lossy(&theirs.stdout),
        "mgit status and git status differ in {}",
        dir.display()
    );
    if expect_clean {
        assert!(
            theirs.stdout.is_empty(),
            "worktree in {} is not clean: {:?}",
            dir.display(),
            String::from_utf8_lossy(&theirs.stdout)
        );
    }
}

#[test]
fn exercises_replay_with_real_git_verification() {
    let root = workdir();
    let hello = root.join("hello");
    let cloned = root.join("cloned_hello");
    let bare = root.join("hello.git");
    let mut clock = Clock::new();

    // --- 1. Setup ---
    std::fs::create_dir_all(&hello).unwrap();
    run_in(&hello, mgit().arg("init").arg("-b").arg("main"), &mut clock, false);

    // --- 2. Commits ---
    write(&hello, "hello.sh", "echo \"Hello, World\"\n");
    run_in(&hello, mgit().arg("add").arg("hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Initial commit"),
        &mut clock,
        false,
    );
    write(&hello, "hello.sh", "echo \"Hello, $1\"\n");
    run_in(&hello, mgit().arg("add").arg("hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Updated hello.sh to accept an argument"),
        &mut clock,
        false,
    );
    write(&hello, "hello.sh", "echo \"Hello, $1\"\n# default name\nname=${1:-World}\n");
    run_in(&hello, mgit().arg("add").arg("hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Default name variable"),
        &mut clock,
        false,
    );
    assert_fsck(&hello);
    assert_log_matches(&hello, &[]);
    assert_status_matches(&hello, true);

    // --- 3. History ---
    let log2 = run_in(&hello, mgit().arg("log").arg("--oneline").arg("-2"), &mut clock, false);
    assert_eq!(log2.lines().count(), 2);
    let pretty = run_in(
        &hello,
        mgit()
            .arg("log")
            .arg("--pretty=format:* %h %ad | %s [%an]")
            .arg("--date=short"),
        &mut clock,
        false,
    );
    assert!(pretty.contains("* ") && pretty.contains("Initial commit"));
    let since = run_in(
        &hello,
        mgit().arg("log").arg("--oneline").arg("--since=1 hour ago"),
        &mut clock,
        false,
    );
    assert_eq!(since.lines().count(), 3, "--since must include fresh commits");

    // --- 4. Time travel ---
    let root_hash = run_in(&hello, mgit().arg("log").arg("--oneline"), &mut clock, false)
        .lines()
        .last()
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    run_in(&hello, mgit().arg("checkout").arg(&root_hash), &mut clock, false);
    assert_eq!(read(&hello, "hello.sh"), "echo \"Hello, World\"\n");
    run_in(&hello, mgit().arg("checkout").arg("main"), &mut clock, false);
    assert_fsck(&hello);

    // --- 5. Tags ---
    run_in(&hello, mgit().arg("tag").arg("v1"), &mut clock, false);
    run_in(&hello, mgit().arg("tag").arg("v1-beta").arg("v1^"), &mut clock, false);
    let tags = run_in(&hello, mgit().arg("tag"), &mut clock, false);
    assert_eq!(tags, "v1\nv1-beta\n");
    run_in(&hello, mgit().arg("checkout").arg("v1-beta"), &mut clock, false);
    run_in(&hello, mgit().arg("checkout").arg("v1"), &mut clock, false);
    run_in(&hello, mgit().arg("checkout").arg("main"), &mut clock, false);

    // --- 6. Reverts, reset, reflog expire, gc, amend ---
    write(&hello, "hello.sh", "junk\n");
    run_in(&hello, mgit().arg("checkout").arg("--").arg("hello.sh"), &mut clock, false);
    assert_eq!(read(&hello, "hello.sh"), "echo \"Hello, $1\"\n# default name\nname=${1:-World}\n");
    run_in(&hello, mgit().arg("revert").arg("HEAD"), &mut clock, false);
    run_in(&hello, mgit().arg("tag").arg("oops"), &mut clock, false);
    run_in(&hello, mgit().arg("reset").arg("--hard").arg("v1"), &mut clock, false);
    run_in(&hello, mgit().arg("tag").arg("-d").arg("oops"), &mut clock, false);
    run_in(
        &hello,
        mgit().args(["reflog", "expire", "--expire=now", "--all"]),
        &mut clock,
        false,
    );
    run_in(&hello, mgit().arg("gc").arg("--prune=now"), &mut clock, false);
    write(&hello, "hello.sh", "echo \"Hello, $1\"\n# default name\nname=${1:-World}\n# author: Test\n");
    run_in(&hello, mgit().arg("add").arg("hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("--amend").arg("-m").arg("Default name variable"),
        &mut clock,
        false,
    );
    assert_fsck(&hello);
    assert_status_matches(&hello, true);

    // --- 7. Move and blobs ---
    std::fs::create_dir_all(hello.join("lib")).unwrap();
    run_in(&hello, mgit().arg("mv").arg("hello.sh").arg("lib/hello.sh"), &mut clock, false);
    write(&hello, "Makefile", "run:\n\tbash lib/hello.sh\n");
    run_in(&hello, mgit().arg("add").arg("Makefile"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Added Makefile"),
        &mut clock,
        false,
    );
    let ls_tree = run_in(&hello, mgit().arg("ls-tree").arg("HEAD"), &mut clock, false);
    assert!(ls_tree.contains("040000 tree") && ls_tree.contains("lib"));
    let ls_tree_r = run_in(&hello, mgit().arg("ls-tree").arg("-r").arg("HEAD"), &mut clock, false);
    assert!(ls_tree_r.contains("lib/hello.sh"));
    let cat = run_in(&hello, mgit().args(["cat-file", "-p", "HEAD:lib/hello.sh"]), &mut clock, false);
    assert!(cat.contains("author: Test"));
    let tree_obj = run_in(&hello, mgit().args(["cat-file", "-t", "HEAD^{tree}"]), &mut clock, false);
    assert_eq!(tree_obj.trim(), "tree");

    // --- 8. Branching ---
    run_in(&hello, mgit().arg("checkout").arg("-b").arg("greet"), &mut clock, false);
    write(&hello, "lib/greeter.sh", "#!/bin/bash\n\nGreeter() {\n  who=\"$1\"\n  echo \"Hello, $who\"\n}\n");
    run_in(&hello, mgit().arg("add").arg("lib/greeter.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Added greeter.sh"),
        &mut clock,
        false,
    );
    write(&hello, "lib/hello.sh", "#!/bin/bash\necho \"What's your name\"\nread my_name\necho \"Hello, $my_name\"\n");
    run_in(&hello, mgit().arg("add").arg("lib/hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Interactive prompt on greet"),
        &mut clock,
        false,
    );
    run_in(&hello, mgit().arg("checkout").arg("main"), &mut clock, false);
    write(&hello, "README.md", "greeter says hello\n");
    run_in(&hello, mgit().arg("add").arg("README.md"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Added README.md"),
        &mut clock,
        false,
    );
    assert_fsck(&hello);
    assert_log_matches(&hello, &["--all"]);
    assert_status_matches(&hello, true);

    // --- 9. Merge, conflict, rebase ---
    // 9a: clean merge of main into greet
    run_in(&hello, mgit().arg("checkout").arg("greet"), &mut clock, false);
    run_in(&hello, mgit().arg("merge").arg("main"), &mut clock, false);
    assert!(read(&hello, "README.md") == "greeter says hello\n");
    // 9b: conflict source on main
    run_in(&hello, mgit().arg("checkout").arg("main"), &mut clock, false);
    write(&hello, "lib/hello.sh", "#!/bin/bash\necho \"What's your name?\"\nread my_name\necho \"Hello, $my_name!\"\n");
    run_in(&hello, mgit().arg("add").arg("lib/hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Interactive prompt on main"),
        &mut clock,
        false,
    );
    // 9c: conflict + resolution via --ours
    let pre_merge = run_in(&hello, mgit().arg("checkout").arg("greet"), &mut clock, false);
    let _ = pre_merge;
    run_in(&hello, mgit().arg("merge").arg("main"), &mut clock, true);
    let conflicted = read(&hello, "lib/hello.sh");
    assert!(
        conflicted.contains("<<<<<<<") && conflicted.contains(">>>>>>>"),
        "expected conflict markers, got:\n{}",
        conflicted
    );
    run_in(
        &hello,
        mgit().arg("checkout").arg("--ours").arg("lib/hello.sh"),
        &mut clock,
        false,
    );
    run_in(&hello, mgit().arg("add").arg("lib/hello.sh"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Merged main, kept ours"),
        &mut clock,
        false,
    );
    assert_fsck(&hello);
    assert_status_matches(&hello, true);
    // 9d: reset to the pre-conflict merge state and rebase instead
    let merge_base_hash = run_in(
        &hello,
        mgit().arg("log").arg("--oneline").arg("-3"),
        &mut clock,
        false,
    )
    .lines()
    .last()
    .unwrap()
    .split(' ')
    .next()
    .unwrap()
    .to_string();
    run_in(
        &hello,
        mgit().arg("reset").arg("--hard").arg(&merge_base_hash),
        &mut clock,
        false,
    );
    run_in(&hello, mgit().arg("rebase").arg("main"), &mut clock, true);
    run_in(
        &hello,
        mgit().arg("checkout").arg("--ours").arg("lib/hello.sh"),
        &mut clock,
        false,
    );
    run_in(&hello, mgit().arg("add").arg("lib/hello.sh"), &mut clock, false);
    run_in(&hello, mgit().arg("rebase").arg("--continue"), &mut clock, false);
    run_in(&hello, mgit().arg("checkout").arg("main"), &mut clock, false);
    let ff = run_in(&hello, mgit().arg("merge").arg("greet"), &mut clock, false);
    assert!(ff.contains("Fast-forward"), "expected fast-forward, got: {}", ff);
    assert_fsck(&hello);
    assert_log_matches(&hello, &["--all"]);
    assert_status_matches(&hello, true);

    // --- 10. Clone, fetch, merge origin ---
    run_in(&root, mgit().arg("clone").arg("hello").arg("cloned_hello"), &mut clock, false);
    assert!(cloned.join(".git").is_dir());
    assert_eq!(
        read(&cloned, "README.md"),
        "greeter says hello\n",
        "clone must check out the worktree"
    );
    assert_fsck(&cloned);
    assert_log_matches(&cloned, &[]);
    let remotes = run_in(&cloned, mgit().arg("remote").arg("-v"), &mut clock, false);
    assert!(remotes.contains("origin"), "clone must configure origin: {}", remotes);

    write(&hello, "README.md", "v2\n");
    run_in(&hello, mgit().arg("add").arg("README.md"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Changed README in original"),
        &mut clock,
        false,
    );
    run_in(&cloned, mgit().arg("fetch"), &mut clock, false);
    run_in(&cloned, mgit().arg("merge").arg("origin/main"), &mut clock, false);
    assert_eq!(read(&cloned, "README.md"), "v2\n");
    assert_fsck(&cloned);
    assert_status_matches(&cloned, true);
    // DWIM: checkout greet creates a local branch from origin/greet
    run_in(&cloned, mgit().arg("checkout").arg("greet"), &mut clock, false);
    // pushing greet to the non-bare origin is allowed (not checked out there)
    run_in(&cloned, mgit().arg("push").arg("origin").arg("greet"), &mut clock, false);

    // --- 11. Bare repository, push, pull ---
    run_in(
        &root,
        mgit().arg("clone").arg("--bare").arg("hello").arg("hello.git"),
        &mut clock,
        false,
    );
    assert!(bare.join("HEAD").is_file());
    assert!(bare.join("objects").is_dir());
    assert_fsck(&bare);
    run_in(
        &hello,
        mgit().args(["remote", "add", "shared", "../hello.git"]),
        &mut clock,
        false,
    );
    write(&hello, "README.md", "v3 shared\n");
    run_in(&hello, mgit().arg("add").arg("README.md"), &mut clock, false);
    run_in(
        &hello,
        mgit().arg("commit").arg("-m").arg("Changed README and pushing to shared"),
        &mut clock,
        false,
    );
    run_in(
        &hello,
        mgit().args(["push", "shared", "main"]),
        &mut clock,
        false,
    );
    // the bare repo now has the new tip
    let bare_log = run_in(&bare, git().arg("log").arg("--oneline").arg("-1"), &mut clock, false);
    assert!(
        bare_log.contains("Changed README and pushing to shared"),
        "push must update the bare repo: {}",
        bare_log
    );
    run_in(
        &cloned,
        mgit().args(["remote", "add", "shared", "../hello.git"]),
        &mut clock,
        false,
    );
    run_in(&cloned, mgit().args(["pull", "shared", "main"]), &mut clock, false);
    assert_eq!(read(&cloned, "README.md"), "v3 shared\n");
    assert_fsck(&cloned);
    assert_fsck(&hello);
    assert_fsck(&bare);
    assert_log_matches(&hello, &["--all"]);
    assert_log_matches(&cloned, &["--all"]);
    assert_status_matches(&hello, true);
    assert_status_matches(&cloned, true);

    // Read the final graph with both tools: identical lines modulo graph art.
    let ours_graph = run_in(
        &hello,
        mgit().arg("log").arg("--oneline").arg("--all"),
        &mut clock,
        false,
    );
    let theirs_graph = run_in(
        &hello,
        git().arg("log").arg("--oneline").arg("--all"),
        &mut clock,
        false,
    );
    assert_eq!(ours_graph, theirs_graph);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reads_repository_created_by_real_git() {
    // Real git creates a repo (with a packfile after gc); mgit must read it.
    let root = workdir();
    let mut clock = Clock::new();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    run_in(&repo, git().arg("init").arg("-b").arg("main"), &mut clock, false);
    write(&repo, "a.txt", "one\n");
    run_in(&repo, git().arg("add").arg("a.txt"), &mut clock, false);
    run_in(
        &repo,
        git().arg("commit").arg("-m").arg("first"),
        &mut clock,
        false,
    );
    write(&repo, "a.txt", "one\ntwo\n");
    run_in(&repo, git().arg("add").arg("a.txt"), &mut clock, false);
    run_in(
        &repo,
        git().arg("commit").arg("-m").arg("second"),
        &mut clock,
        false,
    );
    // pack everything so loose objects disappear
    run_in(&repo, git().arg("gc").arg("--prune=now"), &mut clock, false);
    let packs: Vec<_> = std::fs::read_dir(repo.join(".git/objects/pack"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map(|x| x == "pack").unwrap_or(false))
        .collect();
    assert!(!packs.is_empty(), "test requires a packfile to be interesting");

    let ours = run_in(&repo, mgit().arg("log").arg("--oneline"), &mut clock, false);
    let theirs = run_in(&repo, git().arg("log").arg("--oneline"), &mut clock, false);
    assert_eq!(ours, theirs, "mgit must read git's packed repository");
    let cat = run_in(&repo, mgit().args(["cat-file", "-p", "HEAD:a.txt"]), &mut clock, false);
    assert_eq!(cat, "one\ntwo\n");
    let blob_kind = run_in(&repo, mgit().args(["cat-file", "-t", "HEAD:a.txt"]), &mut clock, false);
    assert_eq!(blob_kind.trim(), "blob");

    let _ = std::fs::remove_dir_all(&root);
}
