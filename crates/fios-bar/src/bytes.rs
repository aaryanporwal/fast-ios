//! Memory figures in the menu: MB below 1,000 MB, GB with one decimal above.
//! 1 MB = 1,048,576 bytes, as in `fast-ios measure`.

const MIB: f64 = 1_048_576.0;

/// "2,845 MB": whole megabytes with thousands separators.
pub fn mb(bytes: u64) -> String {
    format!("{} MB", group_thousands(bytes / 1_048_576))
}

/// "829 MB" below 1,000 MB, "2.8 GB" from there. The menu bar label and the
/// big saved figure use it.
pub fn short(bytes: u64) -> String {
    let mb = bytes as f64 / MIB;
    if mb < 1000.0 {
        return format!("{} MB", mb.round() as u64);
    }
    format!("{:.1} GB", mb / 1024.0)
}

/// 1234567 -> "1,234,567".
pub fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 1.6 for 1600 ms: seconds with one decimal.
pub fn seconds_one_decimal(ms: u64) -> String {
    format!("{:.1}", ms as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_048_576;

    #[test]
    fn mb_groups_thousands() {
        assert_eq!(mb(829 * MB), "829 MB");
        assert_eq!(mb(2845 * MB), "2,845 MB");
        assert_eq!(mb(0), "0 MB");
        assert_eq!(mb(1_234_567 * MB), "1,234,567 MB");
        // Truncates, like Swift's integer division.
        assert_eq!(mb(829 * MB + MB - 1), "829 MB");
    }

    #[test]
    fn short_switches_to_gb_at_1000_mb() {
        assert_eq!(short(829 * MB), "829 MB");
        assert_eq!(short(999 * MB), "999 MB");
        assert_eq!(short(1000 * MB), "1.0 GB");
        assert_eq!(short(2016 * MB), "2.0 GB");
        assert_eq!(short(2845 * MB), "2.8 GB");
        assert_eq!(short(4 * 1024 * MB + 512 * MB), "4.5 GB");
    }

    #[test]
    fn short_rounds_megabytes() {
        assert_eq!(short(MB / 2), "1 MB");
        assert_eq!(short(MB * 3 / 2 - 1), "1 MB");
    }

    #[test]
    fn grouping() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1000), "1,000");
        assert_eq!(group_thousands(100_000), "100,000");
    }

    #[test]
    fn seconds() {
        assert_eq!(seconds_one_decimal(1600), "1.6");
        assert_eq!(seconds_one_decimal(40), "0.0");
    }
}
