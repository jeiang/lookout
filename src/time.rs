//! Dates without a library: ISO text out, and "6h", "2026-12-24", "2026-12-24T18:00" or epoch seconds in. All times are UTC.

pub const DAY: u64 = 86_400;

/// Days since 1970 of a Gregorian date, counting years from March.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 306 + 5) / 10 + d
        - 1
        - 719_468
}

pub fn iso(t: u64) -> String {
    let z = (t / DAY) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (
        doy - (153 * mp + 2) / 5 + 1,
        if mp < 10 { mp + 3 } else { mp - 9 },
    );
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        t / 3600 % 24,
        t / 60 % 60,
        t % 60
    )
}

/// "90", "90s", "5m", "6h", "7d", "2w" or "1y" as seconds.
pub fn span(s: &str) -> Option<u64> {
    let cut = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let unit = match &s[cut..] {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => DAY,
        "w" => 7 * DAY,
        "y" => 365 * DAY,
        _ => return None,
    };
    s[..cut].parse::<u64>().ok()?.checked_mul(unit)
}

/// A point in time: a span means that long ago.
pub fn at(s: &str, now: u64) -> Option<u64> {
    if s.len() > 9 && s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse().ok();
    }
    if let Some(ago) = span(s) {
        return Some(now.saturating_sub(ago));
    }
    let (date, clock) = s
        .trim_end_matches('Z')
        .split_once(['T', ' '])
        .unwrap_or((s, "0:0"));
    let p: Vec<i64> = date
        .split('-')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    let c: Vec<i64> = clock
        .split(':')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    let (&[y, m, d], 2..=3) = (p.as_slice(), c.len()) else {
        return None;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1970..=9999).contains(&y) {
        return None;
    }
    let t = days(y, m, d) * DAY as i64 + c[0] * 3600 + c[1] * 60 + c.get(2).copied().unwrap_or(0);
    u64::try_from(t).ok()
}

/// "14 min", "3 h", "2 days".
pub fn words(s: u64) -> String {
    match s {
        0..5400 => format!("{} min", s.div_ceil(60)),
        5400..172_800 => format!("{} h", (s + 1800) / 3600),
        _ => format!("{} days", (s + DAY / 2) / DAY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let now = 1_798_157_378;
        assert_eq!(iso(now), "2026-12-25T00:09:38Z");
        assert_eq!(at(&iso(now), now), Some(now));
        for t in [0, 951_782_400, 1_709_210_096, 4_102_444_799] {
            assert_eq!(at(&iso(t), now), Some(t));
        }
        assert_eq!(at("2026-12-25", now), Some(now - now % DAY));
        assert_eq!(at("2026-12-25T00:09", now), Some(now - 38));
        assert_eq!(
            (at("6h", now), at("1798157378", 5)),
            (Some(now - 21_600), Some(now))
        );
        assert_eq!(
            (
                at("soon", now),
                at("2026-13-01", now),
                at("", now),
                span("5x")
            ),
            (None, None, None, None)
        );
    }
}
