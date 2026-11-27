//! Crash-safety oracle: kill mgit at the N-th write, retry the interrupted
//! command, and require the final state (refs + reachable objects) to
//! converge to the clean run. Atomic writes must never leave a repository
//! half-applied.

use crate::model::{FsOp, Scenario, Side, Step};
use crate::oracle::{self, Snapshot};
use crate::runner::{exec, Ctx};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct CrashOutcome {
    pub scenario: String,
    pub point: u32,
    pub ok: bool,
    pub detail: String,
}

struct CrashCtx {
    mgit: PathBuf,
    sandbox: PathBuf,
}

/// Run the mgit side of a scenario. `crash_at` aborts the process at the
/// N-th atomic write; the interrupted command is retried once without the
/// hook. Returns the end snapshot of refs + reachable objects.
fn run_mgit_side(
    sc: &Scenario,
    ctx: &CrashCtx,
    side: &str,
    crash_at: Option<u32>,
) -> (Snapshot, Option<(usize, String)>) {
    let root = ctx.sandbox.join(format!("{}-{}", sc.id, side));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("repo")).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    if sc.steps.iter().any(|s| matches!(s, Step::Cmd { cwd, .. } if cwd == "base")
        || matches!(s, Step::Fs { cwd, .. } if cwd == "base"))
    {
        // shared base is not needed here: mgit-only replay skips git-only steps
    }
    let base = crate::runner::base_epoch_for(sc.seed);
    let mut retried: Option<(usize, String)> = None;

    for (i, step) in sc.steps.iter().enumerate() {
        match step {
            Step::Fs { op, cwd } => {
                if cwd == "base" {
                    continue; // git-only base is irrelevant for mgit-side runs
                }
                let dir = match cwd.as_str() {
                    "repo" => root.join("repo"),
                    "clone" => root.join("clone"),
                    "bare" => root.join("bare"),
                    _ => root.clone(),
                };
                let _ = apply_fs(op, &dir);
            }
            Step::Cmd { argv, cwd, template, side } => {
                if *side == Side::Git {
                    continue; // base build: git-only
                }
                if cwd == "base" {
                    continue;
                }
                let dir = match cwd.as_str() {
                    "repo" => root.join("repo"),
                    "repo/" => root.join("repo"),
                    "clone" => root.join("clone"),
                    "bare" => root.join("bare"),
                    _ => {
                        if cwd.starts_with("repo/") {
                            root.join("repo").join(cwd.trim_start_matches("repo/"))
                        } else if cwd.starts_with("clone/") {
                            root.join("clone").join(cwd.trim_start_matches("clone/"))
                        } else {
                            root.clone()
                        }
                    }
                };
                let spawn = |argv: &[String], with_crash: bool| -> crate::runner::Exec {
                    let mut c = Command::new(&ctx.mgit);
                    c.current_dir(&dir).env_clear();
                    c.env("PATH", std::env::var("PATH").unwrap_or_default());
                    let t = base + i as i64 * 60;
                    let date = format!("{} +0000", t);
                    for (k, v) in [
                        ("HOME", root.join("home").to_string_lossy().into_owned()),
                        ("TZ", "UTC".to_string()),
                        ("LC_ALL", "C".to_string()),
                        ("LANG", "C".to_string()),
                        ("TERM", "dumb".to_string()),
                        ("PAGER", "cat".to_string()),
                        ("GIT_PAGER", "cat".to_string()),
                        ("GIT_CONFIG_GLOBAL", "/dev/null".to_string()),
                        ("GIT_CONFIG_SYSTEM", "/dev/null".to_string()),
                        ("GIT_AUTHOR_NAME", "Agent Harness".to_string()),
                        ("GIT_AUTHOR_EMAIL", "harness@local".to_string()),
                        ("GIT_COMMITTER_NAME", "Agent Harness".to_string()),
                        ("GIT_COMMITTER_EMAIL", "harness@local".to_string()),
                        ("GIT_AUTHOR_DATE", date.clone()),
                        ("GIT_COMMITTER_DATE", date),
                    ] {
                        c.env(k, v);
                    }
                    if let Some(ceiling) = dir.ancestors().nth(2) {
                        c.env("GIT_CEILING_DIRECTORIES", ceiling);
                    }
                    if with_crash {
                        if let Some(n) = crash_at {
                            c.env("MGIT_CRASH_AT", n.to_string());
                        }
                    }
                    c.args(argv);
                    exec(&mut c)
                };
                // Arm the crash hook only until the first abort: the crash
                // lands in the first command that performs the N-th write,
                // later commands run clean.
                let armed = crash_at.is_some() && retried.is_none();
                let e = spawn(argv, armed);
                let aborted = e.code < 0 && e.err.is_empty();
                if aborted {
                    retried = Some((i, template.clone()));
                    // Retry the interrupted command once, crash hook off.
                    // For rebase, a restart over in-progress state refuses
                    // (like git): recover with --abort, then retry again.
                    let retry = spawn(argv, false);
                    if template == "rebase" && retry.code != 0 {
                        let abort_argv: Vec<String> = vec![
                            "rebase".to_string(),
                            "--abort".to_string(),
                        ];
                        let _ = spawn(&abort_argv, false);
                        let _ = spawn(argv, false);
                    }
                }
            }
        }
    }
    (oracle::snapshot(&root, true), retried)
}

fn apply_fs(op: &FsOp, dir: &Path) -> std::io::Result<()> {
    let target = dir.join(match op {
        FsOp::Mkdir { path } => path.clone(),
        FsOp::Write { path, .. } => path.clone(),
        FsOp::Append { path, .. } => path.clone(),
        FsOp::ChmodX { path } => path.clone(),
        FsOp::Delete { path } => path.clone(),
    });
    match op {
        FsOp::Mkdir { .. } => std::fs::create_dir_all(&target),
        FsOp::Write { content, .. } => {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(&target, content)
        }
        FsOp::Append { line, .. } => {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mut existing = std::fs::read_to_string(&target).unwrap_or_default();
            existing.push_str(line);
            existing.push('\n');
            std::fs::write(&target, existing)
        }
        FsOp::ChmodX { .. } => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(md) = std::fs::metadata(&target) {
                    let mut perms = md.permissions();
                    perms.set_mode(perms.mode() | 0o111);
                    std::fs::set_permissions(&target, perms)?;
                }
                Ok(())
            }
            #[cfg(not(unix))]
            Ok(())
        }
        FsOp::Delete { .. } => std::fs::remove_file(&target).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        }),
    }
}

/// Run the crash battery: reference run + one crash run per point.
pub fn crash_battery(sc: &Scenario, mgit: &Path, sandbox: &Path, points: u32) -> Vec<CrashOutcome> {
    let ctx = CrashCtx {
        mgit: mgit.to_path_buf(),
        sandbox: sandbox.to_path_buf(),
    };
    let (reference, _) = run_mgit_side(sc, &ctx, "ref", None);
    let mut out = Vec::new();
    for n in 0..points {
        let (after, retried) = run_mgit_side(sc, &ctx, &format!("c{}", n), Some(n));
        // Compare refs + reachable objects, ignoring worktree/stat noise.
        let diffs = oracle::diff_snapshots(&reference, &after)
            .into_iter()
            .filter(|(_, layer, _)| matches!(layer.as_str(), "refs" | "objects" | "fsck" | "index"))
            .collect::<Vec<_>>();
        let crashed_somewhere = retried.is_some();
        let ok = diffs.is_empty();
        let detail = if !crashed_somewhere {
            "no write reached this point".to_string()
        } else if ok {
            format!("converged after retry at step {:?}", retried)
        } else {
            format!(
                "state diverged: {:?} (retry at {:?})",
                diffs.first().map(|d| format!("{} {}", d.0, d.1)),
                retried
            )
        };
        out.push(CrashOutcome {
            scenario: sc.id.clone(),
            point: n,
            ok: ok || !crashed_somewhere,
            detail,
        });
    }
    // clean up the per-scenario sandboxes
    let _ = std::fs::remove_dir_all(ctx.sandbox.join(format!("{}-ref", sc.id)));
    for n in 0..points {
        let _ = std::fs::remove_dir_all(ctx.sandbox.join(format!("{}-c{}", sc.id, n)));
    }
    out
}

/// Entry point for the `harness crash` subcommand.
pub fn run_crash(
    scenarios: &[Scenario],
    ctx: &Ctx,
    points: u32,
    label: &str,
) -> Vec<CrashOutcome> {
    let sandbox = ctx.sandbox.clone();
    let _ = std::fs::remove_dir_all(&sandbox);
    std::fs::create_dir_all(&sandbox).unwrap();
    let mut out = Vec::new();
    for sc in scenarios {
        let results = crash_battery(sc, &ctx.mgit, &sandbox, points);
        let bad: Vec<&CrashOutcome> = results.iter().filter(|r| !r.ok).collect();
        for r in &results {
            if !r.ok {
                out.push(CrashOutcome {
                    scenario: r.scenario.clone(),
                    point: r.point,
                    ok: r.ok,
                    detail: r.detail.clone(),
                });
            }
        }
        if bad.is_empty() {
            println!("  {} ok ({} points)", sc.id, results.len());
        } else {
            println!("  {} FAIL: {}", sc.id, bad[0].detail);
        }
    }
    let _ = label;
    out
}
