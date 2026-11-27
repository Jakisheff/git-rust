//! harness: differential parity testing of mgit against real git.

mod crash;
mod grammar;
mod model;
mod oracle;
mod rng;
mod runner;

use model::Scenario;
use runner::{Ctx, Div, Outcome};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match run_cli(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("harness: {}", e);
            1
        }
    };
    std::process::exit(code);
}

fn repo_root() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

use mgit::cli::{flag_value, has_flag};

fn sub_args<'a>(args: &'a [String], sub: &str) -> &'a [String] {
    match args.iter().position(|a| a == sub) {
        Some(i) => &args[i + 1..],
        None => &[],
    }
}

fn set_umask() {
    #[cfg(unix)]
    {
        extern "C" {
            fn umask(mask: u32) -> u32;
        }
        unsafe {
            umask(0o022);
        }
    }
}

fn mgit_bin(root: &Path) -> PathBuf {
    if let Ok(p) = std::env::var("MGIT_BIN") {
        return PathBuf::from(p);
    }
    let debug = root.join("target/debug/mgit");
    let release = root.join("target/release/mgit");
    if debug.exists() {
        debug
    } else if release.exists() {
        release
    } else {
        debug
    }
}

fn git_version() -> String {
    let out = Command::new("git").arg("--version").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn mgit_version(bin: &Path) -> String {
    match Command::new(bin).arg("version").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Err(e) => format!("<unavailable: {}>", e),
    }
}

fn run_cli(args: &[String]) -> Result<i32, String> {
    if args.is_empty() {
        print_usage();
        return Ok(1);
    }
    let root = repo_root();
    match args[0].as_str() {
        "generate" => {
            let sub = sub_args(args, "generate");
            let count: usize = flag_value(sub, "--count")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1000);
            let seed_start: u64 = flag_value(sub, "--seed-start")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1000);
            let out = flag_value(sub, "--out")
                .unwrap_or_else(|| root.join("harness/corpus/corpus.jsonl").to_string_lossy().into_owned());
            let weights = flag_value(sub, "--weights").and_then(|p| {
                let text = std::fs::read_to_string(p).ok()?;
                let v: std::collections::BTreeMap<String, f64> =
                    serde_json::from_str(&text).ok()?;
                Some(v)
            });
            let scenarios = match &weights {
                Some(w) => grammar::generate_weighted(count, seed_start, w),
                None => grammar::generate(count, seed_start),
            };
            Scenario::write_corpus(Path::new(&out), &scenarios)
                .map_err(|e| format!("write corpus: {}", e))?;
            println!(
                "generated {} scenarios (weights: {}) -> {}",
                scenarios.len(),
                weights.is_some(),
                out
            );
            Ok(0)
        }
        "weights" => {
            let sub = sub_args(args, "weights");
            let label = flag_value(sub, "--label").unwrap_or_else(|| "run".to_string());
            let out = flag_value(sub, "--out")
                .unwrap_or_else(|| root.join("harness/coverage/weights.json").to_string_lossy().into_owned());
            let summary_path = root.join(format!("harness/runs/{}-summary.json", label));
            let text = std::fs::read_to_string(&summary_path)
                .map_err(|e| format!("read {}: {}", summary_path.display(), e))?;
            let _summary: Summary = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let mut divs_per_class: std::collections::BTreeMap<String, u64> =
                std::collections::BTreeMap::new();
            // need scenario->class map
            let corpus = flag_value(sub, "--corpus")
                .unwrap_or_else(|| root.join("harness/corpus/corpus.jsonl").to_string_lossy().into_owned());
            let scenarios = Scenario::read_corpus(Path::new(&corpus))
                .map_err(|e| format!("read corpus: {}", e))?;
            let failed: std::collections::HashSet<String> = {
                let divs_path = root.join(format!("harness/runs/{}.jsonl", label));
                let text = std::fs::read_to_string(&divs_path).unwrap_or_default();
                text.lines()
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|l| {
                        serde_json::from_str::<serde_json::Value>(l)
                            .ok()
                            .and_then(|v| v.get("scenario").cloned())
                            .and_then(|v| v.as_str().map(|s| s.to_string()))
                    })
                    .collect()
            };
            for sc in &scenarios {
                if failed.contains(&sc.id) {
                    *divs_per_class.entry(sc.class.clone()).or_insert(0) += 1;
                }
            }
            let mut weights: std::collections::BTreeMap<String, f64> =
                std::collections::BTreeMap::new();
            for c in grammar::CLASSES {
                let base = divs_per_class.get(&c.to_string()).copied().unwrap_or(0) as f64;
                // sqrt-smoothed yield: strong signal without exploding
                weights.insert(c.to_string(), 1.0 + base.sqrt());
            }
            std::fs::write(&out, serde_json::to_string_pretty(&weights).unwrap())
                .map_err(|e| e.to_string())?;
            println!("weights written to {}", out);
            for (k, v) in &weights {
                println!("  {}: {:.2}", k, v);
            }
            Ok(0)
        }
        "run" => {
            let sub = sub_args(args, "run");
            let corpus = flag_value(sub, "--corpus")
                .unwrap_or_else(|| root.join("harness/corpus/corpus.jsonl").to_string_lossy().into_owned());
            let label = flag_value(sub, "--label").unwrap_or_else(|| "run".to_string());
            let classes = flag_value(sub, "--classes")
                .map(|c| c.split(',').map(|s| s.to_string()).collect::<Vec<_>>());
            let limit: Option<usize> = flag_value(sub, "--limit").and_then(|v| v.parse().ok());
            let jobs: usize = flag_value(sub, "--jobs")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4)
                });
            let gate = has_flag(sub, "--gate");
            let coverage = flag_value(sub, "--coverage");
            let mut scenarios = Scenario::read_corpus(Path::new(&corpus))
                .map_err(|e| format!("read corpus {}: {}", corpus, e))?;
            if let Some(id) = flag_value(sub, "--only") {
                scenarios.retain(|s| s.id == id);
            }
            if let Some(ids_file) = flag_value(sub, "--ids") {
                let text = std::fs::read_to_string(&ids_file)
                    .map_err(|e| format!("read ids: {}", e))?;
                let ids: std::collections::HashSet<String> = text
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
                scenarios.retain(|s| ids.contains(&s.id));
            }
            if let Some(cls) = &classes {
                scenarios.retain(|s| cls.contains(&s.class));
            }
            if let Some(l) = limit {
                scenarios.truncate(l);
            }
            if scenarios.is_empty() {
                return Err("no scenarios to run".into());
            }
            let outcomes = run_all(&scenarios, &root, &label, jobs, coverage);
            let code = write_results(&scenarios, &outcomes, &root, &label, gate);
            Ok(code)
        }
        "report" => {
            let sub = sub_args(args, "report");
            let label = flag_value(sub, "--label").unwrap_or_else(|| "run".to_string());
            let path = root.join(format!("harness/runs/{}-summary.json", label));
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("read {}: {}", path.display(), e))?;
            let summary: Summary = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            print_report(&summary);
            Ok(0)
        }
        "matrix" => {
            let sub = sub_args(args, "matrix");
            let label = flag_value(sub, "--label").unwrap_or_else(|| "run".to_string());
            let corpus = flag_value(sub, "--corpus")
                .unwrap_or_else(|| root.join("harness/corpus/corpus.jsonl").to_string_lossy().into_owned());
            let scenarios = Scenario::read_corpus(Path::new(&corpus))
                .map_err(|e| format!("read corpus: {}", e))?;
            let path = root.join(format!("harness/runs/{}-summary.json", label));
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("read {}: {}", path.display(), e))?;
            let summary: Summary = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            let out = flag_value(sub, "--out").unwrap_or_else(|| {
                root.join("parity-matrix.md").to_string_lossy().into_owned()
            });
            write_matrix(&scenarios, &summary, Path::new(&out))?;
            Ok(0)
        }
        "minimize" => {
            let sub = sub_args(args, "minimize");
            let id = flag_value(sub, "--scenario").ok_or("minimize: --scenario is required")?;
            let corpus = flag_value(sub, "--corpus")
                .unwrap_or_else(|| root.join("harness/corpus/corpus.jsonl").to_string_lossy().into_owned());
            let scenarios = Scenario::read_corpus(Path::new(&corpus))
                .map_err(|e| format!("read corpus: {}", e))?;
            let sc = scenarios
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| format!("scenario {} not found", id))?;
            let minimized = minimize_scenario(&sc, &root);
            let out = root.join(format!("harness/runs/minimized/{}.json", id));
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            std::fs::write(&out, serde_json::to_string_pretty(&minimized).unwrap())
                .map_err(|e| e.to_string())?;
            println!(
                "minimized {} steps -> {} steps, saved to {}",
                sc.steps.len(),
                minimized.steps.len(),
                out.display()
            );
            Ok(0)
        }
        "crash" => {
            let sub = sub_args(args, "crash");
            let corpus = flag_value(sub, "--corpus")
                .unwrap_or_else(|| root.join("harness/corpus/corpus.jsonl").to_string_lossy().into_owned());
            let label_clone = flag_value(sub, "--label").unwrap_or_else(|| "crash".to_string());
            let label = label_clone.clone();
            let limit: usize = flag_value(sub, "--limit")
                .and_then(|v| v.parse().ok())
                .unwrap_or(100);
            let points: u32 = flag_value(sub, "--points")
                .and_then(|v| v.parse().ok())
                .unwrap_or(12);
            let stride: usize = flag_value(sub, "--stride")
                .and_then(|v| v.parse().ok())
                .unwrap_or(10);
            let mut scenarios = Scenario::read_corpus(Path::new(&corpus))
                .map_err(|e| format!("read corpus: {}", e))?;
            scenarios.retain(|s| s.class != "packed"); // shared base is git-built
            let sampled: Vec<Scenario> = scenarios
                .into_iter()
                .step_by(stride)
                .take(limit)
                .collect();
            let mgit = mgit_bin(&root);
            let ctx = Ctx::new(mgit, root.join("harness/sandboxes").join(&label));
            println!(
                "crash battery: {} scenarios x {} write points",
                sampled.len(),
                points
            );
            let failures = crash::run_crash(&sampled, &ctx, points, &label);
            let total_points: usize = sampled.len() * points as usize;
            println!(
                "crash battery done: {}/{} points converged or unreached, {} violations",
                total_points - failures.len(),
                total_points,
                failures.len()
            );
            for f in &failures {
                println!("  FAIL {} @{}: {}", f.scenario, f.point, f.detail);
            }
            if failures.is_empty() {
                Ok(0)
            } else {
                Ok(1)
            }
        }
        "version" => {
            println!("harness 0.1.0");
            Ok(0)
        }
        _ => {
            print_usage();
            Ok(1)
        }
    }
}

fn print_usage() {
    println!("harness: differential parity testing of mgit vs git");
    println!();
    println!("  harness generate [--count N] [--seed-start N] [--out PATH]");
    println!("  harness run [--corpus PATH] [--classes a,b] [--limit N] [--jobs N]");
    println!("              [--label NAME] [--gate]");
    println!("  harness report [--label NAME]");
    println!("  harness matrix [--label NAME] [--corpus PATH] [--out PATH]");
    println!("  harness minimize --scenario ID [--corpus PATH]");
}

fn run_all(
    scenarios: &[Scenario],
    root: &Path,
    label: &str,
    jobs: usize,
    coverage: Option<String>,
) -> Vec<Outcome> {
    set_umask();
    let mgit = mgit_bin(root);
    let sandbox = root.join("harness/sandboxes").join(label);
    let _ = std::fs::remove_dir_all(&sandbox);
    std::fs::create_dir_all(&sandbox).unwrap();
    let profile = coverage.map(|p| {
        let path = root.join(p);
        let _ = std::fs::create_dir_all(&path);
        path
    });
    println!(
        "running {} scenarios with {} jobs (mgit: {}, git: {}, coverage: {})",
        scenarios.len(),
        jobs,
        mgit.display(),
        git_version(),
        profile.is_some()
    );
    let start = Instant::now();
    let total = scenarios.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let chunk = (total + jobs - 1) / jobs;
    let mut outcomes: Vec<Outcome> = Vec::new();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for t in 0..jobs {
            let lo = t * chunk;
            let hi = ((t + 1) * chunk).min(total);
            if lo >= hi {
                continue;
            }
            let ctx = Ctx::new(mgit.clone(), sandbox.clone());
            let ctx = Ctx {
                profile: profile.clone(),
                ..ctx
            };
            let done = &done;
            handles.push(scope.spawn(move || {
                let mut part = Vec::new();
                for i in lo..hi {
                    let outcome = runner::run_scenario(&scenarios[i], &ctx);
                    let d = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    if d % 100 == 0 {
                        println!("  {}/{} scenarios", d, total);
                    }
                    part.push(outcome);
                }
                part
            }));
        }
        for h in handles {
            match h.join() {
                Ok(mut part) => outcomes.append(&mut part),
                Err(_) => eprintln!("harness: worker thread panicked"),
            }
        }
    });
    println!("done in {:.1}s", start.elapsed().as_secs_f64());
    outcomes
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Summary {
    label: String,
    total: usize,
    scenarios_failed: usize,
    divergences: usize,
    determinism_failures: usize,
    duration_sec: f64,
    git: String,
    mgit: String,
    clusters: BTreeMap<String, ClusterInfo>,
    coverage: BTreeMap<String, CellInfo>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct ClusterInfo {
    count: usize,
    example: String,
    detail: String,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct CellInfo {
    runs: usize,
    fails: usize,
}

fn write_results(
    scenarios: &[Scenario],
    outcomes: &[Outcome],
    root: &Path,
    label: &str,
    gate: bool,
) -> i32 {
    let mut summary = Summary {
        label: label.to_string(),
        total: scenarios.len(),
        scenarios_failed: outcomes.iter().filter(|o| !o.divs.is_empty()).count(),
        divergences: outcomes.iter().map(|o| o.divs.len()).sum(),
        determinism_failures: outcomes.iter().filter(|o| !o.deterministic).count(),
        duration_sec: 0.0,
        git: git_version(),
        mgit: mgit_version(&mgit_bin(root)),
        clusters: BTreeMap::new(),
        coverage: BTreeMap::new(),
    };
    let mut all_divs: Vec<&Div> = Vec::new();
    for (sc, o) in scenarios.iter().zip(outcomes.iter()) {
        for d in &o.divs {
            all_divs.push(d);
            let e = summary
                .clusters
                .entry(d.cluster.clone())
                .or_insert_with(|| ClusterInfo {
                    count: 0,
                    example: sc.id.clone(),
                    detail: d.detail.clone(),
                });
            e.count += 1;
        }
        for (template, class) in &o.coverage {
            let cell = summary
                .coverage
                .entry(format!("{}|{}", template, class))
                .or_default();
            cell.runs += 1;
        }
        if !o.divs.is_empty() {
            for d in &o.divs {
                let cell = summary
                    .coverage
                    .entry(format!("{}|{}", d.template, sc.class))
                    .or_default();
                cell.fails += 1;
            }
        }
    }
    let runs_dir = root.join("harness/runs");
    std::fs::create_dir_all(&runs_dir).unwrap();
    let div_path = runs_dir.join(format!("{}.jsonl", label));
    runner::write_divs(&div_path, &all_divs.iter().map(|d| (*d).clone()).collect::<Vec<_>>())
        .unwrap();
    let summary_path = runs_dir.join(format!("{}-summary.json", label));
    std::fs::write(&summary_path, serde_json::to_string_pretty(&summary).unwrap()).unwrap();
    print_report(&summary);
    if gate && (summary.divergences > 0 || summary.determinism_failures > 0) {
        println!(
            "GATE FAILED: {} divergences, {} determinism failures",
            summary.divergences, summary.determinism_failures
        );
        return 1;
    }
    if gate {
        println!("GATE PASSED");
    }
    0
}

fn print_report(s: &Summary) {
    println!();
    println!("== run '{}' ==", s.label);
    println!(
        "scenarios: {}, failed: {}, divergences: {}, determinism failures: {}",
        s.total, s.scenarios_failed, s.divergences, s.determinism_failures
    );
    println!("mgit: {} | {}", s.mgit, s.git);
    if s.clusters.is_empty() {
        println!("clusters: none (clean run)");
        return;
    }
    println!("clusters ({}):", s.clusters.len());
    for (name, c) in s.clusters.iter().rev().take(40) {
        println!("  {:4}x  {}  [{}]", c.count, name, c.example);
        println!("        {}", c.detail);
    }
}

fn write_matrix(scenarios: &[Scenario], s: &Summary, out: &Path) -> Result<(), String> {
    let classes: Vec<String> = {
        let mut v: Vec<String> = scenarios.iter().map(|sc| sc.class.clone()).collect();
        v.sort();
        v.dedup();
        v
    };
    let mut templates: Vec<String> = s.coverage.keys().map(|k| k.split('|').next().unwrap().to_string()).collect();
    templates.sort();
    templates.dedup();
    let mut text = String::from("# Parity matrix: mgit vs git\n\n");
    text.push_str(&format!(
        "run `{}`: {} scenarios, {} divergences. Cells: `ok` parity holds, `X` divergence, `.` not covered.\n\n",
        s.label, s.total, s.divergences
    ));
    let mut header = String::from("| template |");
    for c in &classes {
        header.push_str(&format!(" {} |", c));
    }
    text.push_str(&header);
    text.push_str("\n|---");
    for _ in &classes {
        text.push_str("|---");
    }
    text.push_str("|\n");
    for t in &templates {
        let mut row = format!("| {} |", t);
        for c in &classes {
            let cell = s.coverage.get(&format!("{}|{}", t, c));
            row.push_str(match cell {
                None => " . |",
                Some(info) if info.fails > 0 => " X |",
                Some(_) => " ok |",
            });
        }
        text.push_str(&row);
        text.push('\n');
    }
    std::fs::write(out, text).map_err(|e| e.to_string())?;
    println!("matrix written to {}", out.display());
    Ok(())
}

fn minimize_scenario(sc: &Scenario, root: &Path) -> Scenario {
    let ctx = Ctx::new(
        mgit_bin(root),
        root.join("harness/sandboxes/minimize"),
    );
    let _ = std::fs::remove_dir_all(&ctx.sandbox);
    std::fs::create_dir_all(&ctx.sandbox).unwrap();
    let full = runner::run_scenario(sc, &ctx);
    let target = match full.divs.first() {
        Some(d) => d.cluster.clone(),
        None => return sc.clone(),
    };
    let still_failing = |steps: &[model::Step]| -> bool {
        let candidate = Scenario {
            id: format!("{}-min", sc.id),
            seed: sc.seed,
            class: sc.class.clone(),
            steps: steps.to_vec(),
        };
        let out = runner::run_scenario(&candidate, &ctx);
        out.divs.iter().any(|d| d.cluster == target)
    };
    let mut steps = sc.steps.clone();
    let mut n = 2usize;
    loop {
        if steps.len() <= 1 {
            break;
        }
        let len = steps.len();
        let chunk = (len + n - 1) / n;
        let mut reduced = false;
        for start in (0..len).step_by(chunk) {
            let end = (start + chunk).min(len);
            let mut trial: Vec<model::Step> = steps[..start].to_vec();
            trial.extend_from_slice(&steps[end..]);
            if trial.is_empty() {
                continue;
            }
            if still_failing(&trial) {
                steps = trial;
                reduced = true;
                n = n.max(2) - 1;
                break;
            }
        }
        if reduced {
            continue;
        }
        if n >= steps.len() {
            break;
        }
        n = (n * 2).min(steps.len());
    }
    Scenario {
        id: sc.id.clone(),
        seed: sc.seed,
        class: sc.class.clone(),
        steps,
    }
}
