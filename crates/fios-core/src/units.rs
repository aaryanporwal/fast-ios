//! Durations and numbers as fast-ios writes them for people, and the
//! duration flags it reads (`--ttl 30m`, `--wait-for-memory 5m`,
//! `FASTIOS_POOL_IDLE=30m`).

/// "30 s", "5 min", "1 min 30 s" (Swift's `LeaseManager.duration`).
pub fn duration(seconds: f64) -> String {
    let s = seconds.round() as i64;
    if s < 60 {
        return format!("{s} s");
    }
    if s % 60 == 0 { format!("{} min", s / 60) } else { format!("{} min {} s", s / 60, s % 60) }
}

/// "90s", "30m", "2h", or a bare number of minutes, in seconds (Swift's
/// `FastIOSCommands.parseDuration`). None when it is none of those.
pub fn parse_duration(s: &str) -> Option<f64> {
    let unit = match s.chars().last()? {
        's' => Some(1.0),
        'm' => Some(60.0),
        'h' => Some(3600.0),
        _ => None,
    };
    if let Some(unit) = unit
        && let Some(n) = number(&s[..s.len() - 1])
    {
        return Some(n * unit);
    }
    number(s).map(|n| n * 60.0)
}

/// Swift's `Double(String)`: no surrounding spaces, no empty string.
fn number(s: &str) -> Option<f64> {
    if s.is_empty() || s.trim() != s {
        return None;
    }
    s.parse().ok()
}

/// One decimal: `String(format: "%.1f", x)` (Swift's `Bench.fmt`).
pub fn fmt1(x: f64) -> String {
    format!("{x:.1}")
}

/// Rounded to tenths, as the Swift code did with `(x * 10).rounded() / 10`.
pub fn tenths(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Rounded to hundredths (`Bench.round2`).
pub fn hundredths(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_words() {
        assert_eq!(duration(0.0), "0 s");
        assert_eq!(duration(29.6), "30 s");
        assert_eq!(duration(300.0), "5 min");
        assert_eq!(duration(90.0), "1 min 30 s");
        assert_eq!(duration(1200.0), "20 min");
    }

    #[test]
    fn duration_flags_parse() {
        assert_eq!(parse_duration("90s"), Some(90.0));
        assert_eq!(parse_duration("30m"), Some(1800.0));
        assert_eq!(parse_duration("2h"), Some(7200.0));
        assert_eq!(parse_duration("1.5m"), Some(90.0));
        assert_eq!(parse_duration("10"), Some(600.0));
        assert_eq!(parse_duration("0"), Some(0.0));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("m"), None);
        assert_eq!(parse_duration("soon"), None);
        assert_eq!(parse_duration(" 5m"), None);
    }

    #[test]
    fn numbers_round_like_swift() {
        assert_eq!(fmt1(3.0), "3.0");
        assert_eq!(fmt1(29.52), "29.5");
        assert_eq!(tenths(1.26), 1.3);
        assert_eq!(hundredths(1.2551), 1.26);
    }
}
