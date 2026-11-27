//! Deterministic sandbox runner: executes a scenario on the mgit side (A)
//! and the git side (B), snapshots state via the real git binary, and
//! records divergences.

use crate::model::{FsOp, Scenario, Side, Step};
use crate::oracle::{self, Snapshot};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const GIT: &str = "git";
pub const BASE_EPOCH: i64 = 1732640000; // 2024-11-26 19:33:20 UTC
const TIMEOUT: Duration = Duration::from_secs(30);

pub struct Ctx {
    pub mgit: PathBuf,
    pub sandbox: PathBuf,
    /// When set, mgit children write LLVM coverage profiles here
    /// (<dir>/<scenario>-%p.profraw).
    pub profile: Option<PathBuf>,
}

impl Ctx {
    pub fn new(mgit: PathBuf, sandbox: PathBuf) -> Ctx {
        Ctx {
            mgit,
            sandbox,
            profile: None,
        }
    }
}

pub struct Exec {
    pub code: i32,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

pub fn exec(cmd: &mut Command) -> Exec {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match cmd.spawn() {
        Ok(mut child) => {
            let start = Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let mut out = Vec::new();
                        let mut err = Vec::new();
                        if let Some(mut p) = child.stdout.take() {
                            let _ = std::io::Read::read_to_end(&mut p, &mut out);
                        }
                        if let Some(mut p) = child.stderr.take() {
                            let _ = std::io::Read::read_to_end(&mut p, &mut err);
                        }
                        return Exec {
                            code: status.code().unwrap_or(-1),
                            out,
                            err,
                        };
                    }
                    Ok(None) => {
                        if start.elapsed() > TIMEOUT {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Exec {
                                code: -1,
                                out: Vec::new(),
                                err: b"<timeout>".to_vec(),
                            };
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => {
                        return Exec {
                            code: -1,
                            out: Vec::new(),
                            err: format!("{}", e).into_bytes(),
                        };
                    }
                }
            }
        }
        Err(e) => Exec {
            code: -2,
            out: Vec::new(),
            err: format!("{}", e).into_bytes(),
        },
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Div {
    pub scenario: String,
    pub step: usize,
    pub template: String,
    pub layer: String,
    pub detail: String,
    pub cluster: String,
}

impl Div {
    fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap()
    }
}

pub struct Outcome {
    pub divs: Vec<Div>,
    pub deterministic: bool,
    pub coverage: Vec<(String, String)>,
}

pub fn base_epoch_for(seed: u64) -> i64 {
    BASE_EPOCH + ((seed % 86400) as i64) * 60
}

fn env_for(step_idx: usize, base: i64, home: &Path) -> Vec<(String, String)> {
    let t = base + step_idx as i64 * 60;
    let date = format!("{} +0000", t);
    vec![
        ("HOME".to_string(), home.to_string_lossy().into_owned()),
        ("TZ".to_string(), "UTC".to_string()),
        ("LC_ALL".to_string(), "C".to_string()),
        ("LANG".to_string(), "C".to_string()),
        ("TERM".to_string(), "dumb".to_string()),
        ("PAGER".to_string(), "cat".to_string()),
        ("GIT_PAGER".to_string(), "cat".to_string()),
        ("COLUMNS".to_string(), "80".to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), "/dev/null".to_string()),
        ("GIT_CONFIG_SYSTEM".to_string(), "/dev/null".to_string()),
        (
            "GIT_AUTHOR_NAME".to_string(),
            "Agent Harness".to_string(),
        ),
        (
            "GIT_AUTHOR_EMAIL".to_string(),
            "harness@local".to_string(),
        ),
        (
            "GIT_COMMITTER_NAME".to_string(),
            "Agent Harness".to_string(),
        ),
        (
            "GIT_COMMITTER_EMAIL".to_string(),
            "harness@local".to_string(),
        ),
        ("GIT_AUTHOR_DATE".to_string(), date.clone()),
        ("GIT_COMMITTER_DATE".to_string(), date),
    ]
}

fn prepare(cmd: &mut Command, cwd: &Path, home: &Path, step_idx: usize, base: i64) {
    cmd.current_dir(cwd).env_clear();
    cmd.env("PATH", std::env::var("PATH").unwrap_or_default());
    for (k, v) in env_for(step_idx, base, home) {
        cmd.env(k, v);
    }
    // Sandbox isolation: git and mgit must not discover repositories
    // above the sandbox side root, whatever happens to the cwd.
    if let Some(ceiling) = cwd.ancestors().nth(2) {
        cmd.env("GIT_CEILING_DIRECTORIES", ceiling);
    }
}

/// Prepare an mgit invocation, optionally with an LLVM profile path.
fn prepare_mgit(
    cmd: &mut Command,
    cwd: &Path,
    home: &Path,
    step_idx: usize,
    base: i64,
    profile: Option<&Path>,
) {
    prepare(cmd, cwd, home, step_idx, base);
    if let Some(p) = profile {
        cmd.env(
            "LLVM_PROFILE_FILE",
            p.to_string_lossy().into_owned() + "-%p.profraw",
        );
    }
}

fn logical(side_root: &Path, cwd: &str) -> Option<PathBuf> {
    // "repo/lib" style subdirectories resolve under the logical dir.
    if let Some(sub) = cwd.strip_prefix("repo/").filter(|s| !s.is_empty()) {
        if sub.contains("..") {
            return None;
        }
        return Some(side_root.join("repo").join(sub));
    }
    if let Some(sub) = cwd.strip_prefix("clone/").filter(|s| !s.is_empty()) {
        if sub.contains("..") {
            return None;
        }
        return Some(side_root.join("clone").join(sub));
    }
    match cwd {
        "repo" => Some(side_root.join("repo")),
        "clone" => Some(side_root.join("clone")),
        "bare" => Some(side_root.join("bare")),
        "root" => Some(side_root.to_path_buf()),
        _ => None,
    }
}

fn apply_fs(op: &FsOp, dir: &Path) -> std::io::Result<()> {
    let target = dir.join(&op_path(op));
    match op {
        FsOp::Mkdir { .. } => fs::create_dir_all(&target),
        FsOp::Write { content, .. } => {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            fs::write(&target, content)
        }
        FsOp::Append { line, .. } => {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            let mut existing = fs::read_to_string(&target).unwrap_or_default();
            existing.push_str(line);
            existing.push('\n');
            fs::write(&target, existing)
        }
        FsOp::ChmodX { .. } => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let md = fs::metadata(&target)?;
                let mut perms = md.permissions();
                perms.set_mode(perms.mode() | 0o111);
                fs::set_permissions(&target, perms)
            }
            #[cfg(not(unix))]
            Ok(())
        }
        FsOp::Delete { .. } => fs::remove_file(&target).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        }),
    }
}

fn op_path(op: &FsOp) -> String {
    match op {
        FsOp::Mkdir { path } => path.clone(),
        FsOp::Write { path, .. } => path.clone(),
        FsOp::Append { path, .. } => path.clone(),
        FsOp::ChmodX { path } => path.clone(),
        FsOp::Delete { path } => path.clone(),
    }
}

fn sandbox_dirs(sbx: &Path) {
    for side in ["A", "B", "A2"] {
        let _ = fs::remove_dir_all(sbx.join(side));
        fs::create_dir_all(sbx.join(side).join("repo")).unwrap();
        fs::create_dir_all(sbx.join(side).join("home")).unwrap();
    }
    let _ = fs::remove_dir_all(sbx.join("base"));
}

/// Run one scenario in its own sandbox. Returns divergences and coverage.
pub fn run_scenario(sc: &Scenario, ctx: &Ctx) -> Outcome {
    let sbx = ctx.sandbox.join(&sc.id);
    sandbox_dirs(&sbx);
    let base = base_epoch_for(sc.seed);
    let profile = ctx.profile.as_ref().map(|d| {
        let _ = fs::create_dir_all(d);
        d.join(&sc.id)
    });
    let mut divs: Vec<Div> = Vec::new();
    let mut coverage: Vec<(String, String)> = Vec::new();
    let uses_base = sc
        .steps
        .iter()
        .any(|s| matches!(s, Step::Fs { cwd, .. } if cwd == "base") || matches!(s, Step::Cmd { cwd, .. } if cwd == "base"));
    if uses_base {
        fs::create_dir_all(sbx.join("base")).unwrap();
    }

    for (i, step) in sc.steps.iter().enumerate() {
        match step {
            Step::Fs { op, cwd } => {
                if cwd == "base" {
                    apply_fs(op, &sbx.join("base")).unwrap();
                } else {
                    for side in ["A", "B", "A2"] {
                        if let Some(dir) = logical(&sbx.join(side), cwd) {
                            // replay side A2 only needs mgit-relevant dirs
                            apply_fs(op, &dir).unwrap();
                        }
                    }
                }
            }
            Step::Cmd { argv, cwd, template, side } => {
                if *side == Side::Git {
                    // git-only command (shared base build)
                    if cwd == "base" {
                        let mut c = Command::new(GIT);
                        c.arg("-C").arg(sbx.join("base")).args(argv);
                        let e = exec(&mut c);
                        if e.code != 0 {
                            divs.push(Div {
                                scenario: sc.id.clone(),
                                step: i,
                                template: template.clone(),
                                layer: "setup".to_string(),
                                detail: format!("git-only setup failed: {}", e.code),
                                cluster: format!("{}|setup", template),
                            });
                        }
                    }
                    continue;
                }
                coverage.push((template.clone(), sc.class.clone()));
                let home_a = sbx.join("A/home");
                let home_b = sbx.join("B/home");
                let home_a2 = sbx.join("A2/home");

                let mut cmd_a = Command::new(&ctx.mgit);
                prepare_mgit(
                    &mut cmd_a,
                    logical(&sbx.join("A"), cwd).as_deref().unwrap_or(&sbx),
                    &home_a,
                    i,
                    base,
                    profile.as_deref(),
                );
                cmd_a.args(argv);
                let ea = exec(&mut cmd_a);

                let mut cmd_b = Command::new(GIT);
                prepare(&mut cmd_b, logical(&sbx.join("B"), cwd).as_deref().unwrap_or(&sbx), &home_b, i, base);
                cmd_b.args(argv);
                let eb = exec(&mut cmd_b);

                // replay for determinism (mgit only, side A2): exit codes only,
                // stdout may embed sandbox-specific paths.
                let mut cmd_a2 = Command::new(&ctx.mgit);
                prepare_mgit(
                    &mut cmd_a2,
                    logical(&sbx.join("A2"), cwd).as_deref().unwrap_or(&sbx),
                    &home_a2,
                    i,
                    base,
                    profile.as_deref(),
                );
                cmd_a2.args(argv);
                let ea2 = exec(&mut cmd_a2);
                if ea.code != ea2.code {
                    divs.push(Div {
                        scenario: sc.id.clone(),
                        step: i,
                        template: template.clone(),
                        layer: "replay".to_string(),
                        detail: format!("exit {} vs {}", ea.code, ea2.code),
                        cluster: format!("{}|replay", template),
                    });
                }

                // exit code parity
                if ea.code != eb.code {
                    let e1 = String::from_utf8_lossy(&ea.err);
                    let e2 = String::from_utf8_lossy(&eb.err);
                    let first = |s: &str| {
                        s.lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(80)
                            .collect::<String>()
                    };
                    divs.push(Div {
                        scenario: sc.id.clone(),
                        step: i,
                        template: template.clone(),
                        layer: "exit".to_string(),
                        detail: format!(
                            "mgit {} ({}) vs git {} ({})",
                            ea.code,
                            first(&e1),
                            eb.code,
                            first(&e2)
                        ),
                        cluster: format!("{}|exit|{}|{}", template, ea.code, eb.code),
                    });
                }

                // whitelisted text parity
                if oracle::TEXT_WHITELIST.contains(&template.as_str()) {
                    let ta = oracle::canon(&ea.out);
                    let tb = oracle::canon(&eb.out);
                    if ta != tb {
                        let first = first_text_diff(&ta, &tb);
                        divs.push(Div {
                            scenario: sc.id.clone(),
                            step: i,
                            template: template.clone(),
                            layer: "text".to_string(),
                            detail: first.clone(),
                            cluster: format!("{}|text|{}", template, first),
                        });
                    }
                }

                // post-step state snapshot (skip for read-only templates)
                if !oracle::READ_ONLY.contains(&template.as_str()) {
                    let sa = oracle::snapshot(&sbx.join("A"), false);
                    let sb = oracle::snapshot(&sbx.join("B"), false);
                    push_state_divs(&mut divs, sc, i, template, &sa, &sb);
                }
            }
        }
    }

    // End-of-scenario full snapshot + replay comparison.
    let sa = oracle::snapshot(&sbx.join("A"), true);
    let sb = oracle::snapshot(&sbx.join("B"), true);
    push_state_divs(&mut divs, sc, usize::MAX, "end", &sa, &sb);
    let sa2 = oracle::snapshot(&sbx.join("A2"), true);
    push_state_divs(&mut divs, sc, usize::MAX, "replay", &sa, &sa2);

    if std::env::var("HARNESS_KEEP").map(|v| v.is_empty()).unwrap_or(true) {
        let _ = fs::remove_dir_all(&sbx);
    }
    let deterministic = !divs.iter().any(|d| d.layer == "replay");
    Outcome {
        divs,
        deterministic,
        coverage,
    }
}

fn push_state_divs(
    divs: &mut Vec<Div>,
    sc: &Scenario,
    step: usize,
    template: &str,
    sa: &Snapshot,
    sb: &Snapshot,
) {
    for (dir, layer, first) in oracle::diff_snapshots(sa, sb) {
        divs.push(Div {
            scenario: sc.id.clone(),
            step,
            template: template.to_string(),
            layer: format!("{}:{}", layer, dir),
            detail: first.clone(),
            cluster: format!("{}|{}:{}|{}", template, layer, dir, cluster_line(&first)),
        });
    }
}

fn cluster_line(first: &str) -> String {
    // Strip volatile numbers (line indexes) so clusters stay stable.
    let mut s = first.to_string();
    if let Some((_, rest)) = s.split_once(": ") {
        s = rest.to_string();
    }
    s.chars().take(60).collect()
}

fn first_text_diff(a: &str, b: &str) -> String {
    let la: Vec<&str> = a.lines().collect();
    let lb: Vec<&str> = b.lines().collect();
    for i in 0..la.len().max(lb.len()) {
        let x = la.get(i).copied().unwrap_or("<eof>");
        let y = lb.get(i).copied().unwrap_or("<eof>");
        if x != y {
            return format!("line {}: {} | {}", i + 1, x, y);
        }
    }
    "<equal>".to_string()
}

/// Write divergence records as JSONL.
pub fn write_divs(path: &Path, divs: &[Div]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::File::create(path)?;
    for d in divs {
        writeln!(f, "{}", d.to_json())?;
    }
    Ok(())
}
