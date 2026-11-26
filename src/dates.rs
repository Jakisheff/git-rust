//! Calendar math and git-style date formatting.
//! Algorithms from Howard Hinnant's civil_from_days / days_from_civil.

use crate::error::{err, Error, Result};

/// Parse "+0500" style into minutes east of UTC.
pub fn parse_tz(s: &str) -> Result<i32> {
    let b = s.as_bytes();
    if b.len() == 5 && (b[0] == b'+' || b[0] == b'-') && b[1..].iter().all(|c| c.is_ascii_digit())
    {
        let h = (b[1] - b'0') as i32 * 10 + (b[2] - b'0') as i32;
        let m = (b[3] - b'0') as i32 * 10 + (b[4] - b'0') as i32;
        let v = h * 60 + m;
        Ok(if b[0] == b'-' { -v } else { v })
    } else {
        err(format!("bad timezone: {:?}", s))
    }
}

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// days since 1970-01-01 -> (year, month 1..=12, day 1..=31)
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

/// (year, month, day) -> days since 1970-01-01
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m as i64 - 3 } else { m as i64 + 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Broken-down local time for an epoch + tz offset (minutes east of UTC).
/// Returns (year, month, day, hour, min, sec, weekday_index) where weekday 0 = Thursday.
pub fn date_parts(epoch: i64, tz_minutes: i32) -> (i64, u32, u32, u32, u32, u32, usize) {
    let local = epoch + tz_minutes as i64 * 60;
    let days = local.div_euclid(86400);
    let secs = local.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let h = (secs / 3600) as u32;
    let mi = ((secs % 3600) / 60) as u32;
    let s = (secs % 60) as u32;
    let wd = days.rem_euclid(7) as usize; // 0 = Thursday (1970-01-01)
    (y, m, d, h, mi, s, wd)
}

pub fn format_tz(tz_minutes: i32) -> String {
    let sign = if tz_minutes < 0 { '-' } else { '+' };
    let a = tz_minutes.abs();
    format!("{}{:02}{:02}", sign, a / 60, a % 60)
}

/// git default (medium) date: "Thu Nov 26 19:05:00 2026 +0500"
pub fn format_date_medium(epoch: i64, tz_minutes: i32) -> String {
    let (y, m, d, h, mi, s, wd) = date_parts(epoch, tz_minutes);
    format!(
        "{} {} {:2} {:02}:{:02}:{:02} {} {}",
        WEEKDAYS[wd],
        MONTHS[(m - 1) as usize],
        d,
        h,
        mi,
        s,
        y,
        format_tz(tz_minutes)
    )
}

/// git --date=short: "2026-11-26"
pub fn format_date_short(epoch: i64, tz_minutes: i32) -> String {
    let (y, m, d, ..) = date_parts(epoch, tz_minutes);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// git --date=raw: "1732640000 +0500"
pub fn format_date_raw(epoch: i64, tz_minutes: i32) -> String {
    format!("{} {}", epoch, format_tz(tz_minutes))
}

/// Parse a --since expression into an epoch cutoff.
/// Supports: "N seconds/minutes/hours/days/weeks ago", "YYYY-MM-DD",
/// "YYYY-MM-DD HH:MM:SS".
pub fn parse_since(expr: &str, local_tz_minutes: i32) -> Result<i64> {
    let e = expr.trim();
    if let Some(stripped) = e.strip_suffix(" ago") {
        let parts: Vec<&str> = stripped.split_whitespace().collect();
        if parts.len() != 2 {
            return err(format!("cannot parse --since: {:?}", expr));
        }
        let n: i64 = parts[0]
            .parse()
            .map_err(|_| Error::msg(format!("cannot parse --since number: {}", parts[0])))?;
        let unit = parts[1].trim_end_matches('s');
        let mult = match unit {
            "second" | "sec" => 1,
            "minute" | "min" => 60,
            "hour" => 3600,
            "day" => 86400,
            "week" => 604800,
            _ => return err(format!("unknown --since unit: {}", parts[1])),
        };
        let (now, _) = crate::systime::now_with_local_offset();
        return Ok(now - n * mult);
    }
    // Absolute date, interpreted in local time like git does.
    let parts: Vec<&str> = e.splitn(2, ' ').collect();
    let dparts: Vec<&str> = parts[0].split('-').collect();
    if dparts.len() != 3 {
        return err(format!("cannot parse --since: {:?}", expr));
    }
    let y: i64 = dparts[0].parse().map_err(|_| Error::msg("bad year"))?;
    let m: u32 = dparts[1].parse().map_err(|_| Error::msg("bad month"))?;
    let d: u32 = dparts[2].parse().map_err(|_| Error::msg("bad day"))?;
    let (h, mi, s) = if parts.len() == 2 {
        let t: Vec<&str> = parts[1].split(':').collect();
        if t.len() != 3 {
            return err(format!("cannot parse time in --since: {:?}", expr));
        }
        (
            t[0].parse().map_err(|_| Error::msg("bad hour"))?,
            t[1].parse().map_err(|_| Error::msg("bad minute"))?,
            t[2].parse().map_err(|_| Error::msg("bad second"))?,
        )
    } else {
        (0u32, 0u32, 0u32)
    };
    let days = days_from_civil(y, m, d);
    Ok((days * 86400 + (h as i64 * 3600 + mi as i64 * 60 + s as i64)) - local_tz_minutes as i64 * 60)
}
