use crate::error::Result;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Test hook: MGIT_CRASH_AT=N aborts the process at the N-th atomic write
/// (0-based), simulating a crash mid-write. Set by the parity harness.
static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

fn crash_check() {
    let target = match std::env::var("MGIT_CRASH_AT") {
        Ok(v) => match v.trim().parse::<u64>() {
            Ok(n) => n,
            Err(_) => return,
        },
        Err(_) => return,
    };
    let n = WRITE_SEQ.fetch_add(1, Ordering::SeqCst);
    if n == target {
        // Simulate a hard crash: no cleanup, no unwinding.
        std::process::abort();
    }
}

/// Write a file atomically (tmp file + rename), creating parent dirs.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    crash_check();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".tmp-{}-{}x", std::process::id(), nanos));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Read a small text file, trimmed.
pub fn read_trimmed(path: &Path) -> Result<String> {
    let s = fs::read_to_string(path)?;
    Ok(s.trim().to_string())
}
