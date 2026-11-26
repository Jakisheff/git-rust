//! Current time with local timezone offset, without external crates.

/// Returns (epoch_seconds, utc_offset_minutes) for the current moment.
pub fn now_with_local_offset() -> (i64, i32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (secs, local_offset_minutes(secs))
}

#[cfg(unix)]
fn local_offset_minutes(at: i64) -> i32 {
    #[repr(C)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        tm_gmtoff: i64,
        tm_zone: *const std::ffi::c_char,
    }

    extern "C" {
        fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    }

    unsafe {
        let mut tm = Tm {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 0,
            tm_mon: 0,
            tm_year: 0,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        let t: i64 = at;
        if !localtime_r(&t as *const i64, &mut tm as *mut Tm).is_null() {
            return (tm.tm_gmtoff / 60) as i32;
        }
    }
    0
}

#[cfg(not(unix))]
fn local_offset_minutes(_at: i64) -> i32 {
    0
}
