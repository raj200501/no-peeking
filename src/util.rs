//! Small helpers: temporary directories, UTC timestamps, shell quoting.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A directory under the system temporary directory, removed on drop.
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> std::io::Result<TempDir> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
        let name = format!("no-peeking-{label}-{}-{serial}-{nanos}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path)?;
        Ok(TempDir { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { y + 1 } else { y }, month, day)
}

/// Format unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_utc(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parse a cutoff: unix seconds (`@1700000000` or a bare integer of nine or
/// more digits), `YYYY-MM-DD` (the end of that UTC day), or an ISO 8601
/// timestamp with `Z` or a numeric offset (no offset means UTC).
pub fn parse_time(text: &str) -> Result<i64, String> {
    let text = text.trim();
    let bad = || {
        format!(
            "cannot parse date '{text}' (use YYYY-MM-DD, an ISO 8601 timestamp or @unix-seconds)"
        )
    };
    if let Some(rest) = text.strip_prefix('@') {
        return digits(rest).ok_or_else(bad);
    }
    if text.len() >= 9 {
        if let Some(value) = digits(text) {
            return Ok(value);
        }
    }
    if text.len() < 10 || !text.is_char_boundary(10) {
        return Err(bad());
    }
    let (date, rest) = text.split_at(10);
    let mut fields = date.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err(bad());
    };
    let (y, m, d) = (
        digits(y).ok_or_else(bad)?,
        digits(m).ok_or_else(bad)?,
        digits(d).ok_or_else(bad)?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    // 30 February would be counted on into March: a day the month does not
    // have is not a date.
    if civil_from_days(days_from_civil(y, m, d)) != (y, m, d) {
        return Err(bad());
    }
    let day_start = days_from_civil(y, m, d) * 86_400;
    if rest.is_empty() {
        return Ok(day_start + 86_399);
    }
    let rest = rest
        .strip_prefix('T')
        .or_else(|| rest.strip_prefix(' '))
        .ok_or_else(bad)?;
    let (clock, offset) = if let Some(clock) = rest.strip_suffix('Z') {
        (clock, 0)
    } else if let Some(pos) = rest.rfind(['+', '-']) {
        let sign = if rest.as_bytes()[pos] == b'+' { 1 } else { -1 };
        let zone: String = rest[pos + 1..].chars().filter(|c| *c != ':').collect();
        if zone.len() != 4 {
            return Err(bad());
        }
        let hours = digits(&zone[..2]).ok_or_else(bad)?;
        let minutes = digits(&zone[2..]).ok_or_else(bad)?;
        if hours > 23 || minutes > 59 {
            return Err(bad());
        }
        (rest[..pos].trim_end(), sign * (hours * 3600 + minutes * 60))
    } else {
        (rest, 0)
    };
    let clock = clock.split('.').next().unwrap_or(clock);
    let mut parts = clock.split(':');
    let hh = parts.next().and_then(digits).ok_or_else(bad)?;
    let mm = parts.next().and_then(digits).ok_or_else(bad)?;
    let ss = match parts.next() {
        Some(s) => digits(s).ok_or_else(bad)?,
        None => 0,
    };
    if hh > 23 || mm > 59 || ss > 60 {
        return Err(bad());
    }
    Ok(day_start + hh * 3600 + mm * 60 + ss - offset)
}

/// Write to standard output. A reader that has gone away (`| head`) is not
/// an error of the tool: what is left of the output is dropped.
pub fn print_out(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(format!("cannot write to standard output: {e}")),
    }
}

/// Quote a string for display in a POSIX shell command line.
pub fn shell_quote(text: &str) -> String {
    let safe = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=,".contains(c));
    if safe {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Path of `path` relative to `base` with `/` separators, lossily decoded.
pub fn rel_display(path: &Path, base: &Path) -> String {
    let rel = path.strip_prefix(base).unwrap_or(path);
    let text = rel.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        ".".to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_round_trip() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_709_251_200), "2024-03-01T00:00:00Z");
        assert_eq!(parse_time("2024-03-01T00:00:00Z").unwrap(), 1_709_251_200);
        assert_eq!(
            parse_time("2024-03-01 02:00:00+02:00").unwrap(),
            1_709_251_200
        );
        assert_eq!(
            parse_time("2024-02-29T19:00:00-0500").unwrap(),
            1_709_251_200
        );
        assert_eq!(parse_time("@1709251200").unwrap(), 1_709_251_200);
        assert_eq!(parse_time("1709251200").unwrap(), 1_709_251_200);
    }

    #[test]
    fn date_only_means_end_of_day() {
        assert_eq!(parse_time("2024-03-01").unwrap(), 1_709_251_200 + 86_399);
    }

    #[test]
    fn rejects_garbage() {
        for bad in [
            "",
            "yesterday",
            "2024-13-01",
            "2024-03-01T25:00:00Z",
            "2024/03/01",
        ] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_day_the_month_does_not_have_is_not_a_date() {
        for bad in [
            "2024-02-30",
            "2023-02-29",
            "2024-04-31",
            "2024-02-31T00:00:00Z",
            "2024-01-01T00:00:00+99:00",
            "2024-01-01T00:00:00+01:75",
        ] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
        // The leap day and the widest real offsets are dates.
        assert_eq!(parse_time("2024-02-29").unwrap(), 1_709_164_800 + 86_399);
        assert!(parse_time("2024-01-01T00:00:00+14:00").is_ok());
        assert!(parse_time("2024-01-01T00:00:00-12:00").is_ok());
    }

    #[test]
    fn leap_years_and_negative_times() {
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("src/a.py"), "src/a.py");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn temp_dir_is_removed() {
        let path = {
            let tmp = TempDir::new("util").unwrap();
            assert!(tmp.path().is_dir());
            tmp.path().to_path_buf()
        };
        assert!(!path.exists());
    }
}
