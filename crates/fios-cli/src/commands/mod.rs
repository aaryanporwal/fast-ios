//! One module per group of commands. Each handler parses its words,
//! validates them, asks the engine (`crate::engine`), prints, and returns the
//! exit status (or the error `app` reports).

pub mod apps;
pub mod core;
pub mod daemon;
pub mod fold;
pub mod heal;
pub mod lane;
pub mod lease;
pub mod new;
pub mod run_mac;
pub mod shot;
pub mod simple;
pub mod template;
pub mod update;

use serde_json::Value;

/// A string field of a JSON object ("" when absent).
pub(crate) fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A string field that may be absent or null.
pub(crate) fn opt_s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// An integer field (0 when absent or not an integer).
pub(crate) fn int(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// An integer field that may be absent or null.
pub(crate) fn opt_int(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

/// A number field (integers too).
pub(crate) fn num(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

pub(crate) fn boolean(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

/// An array field (empty when absent).
pub(crate) fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// The strings of an array field.
pub(crate) fn strs(v: &Value, key: &str) -> Vec<String> {
    arr(v, key).iter().filter_map(Value::as_str).map(String::from).collect()
}

/// "123 MB" from bytes.
pub(crate) fn mb(bytes: i64) -> String {
    format!("{} MB", bytes / 1_048_576)
}

/// One decimal, as Swift's `String(format: "%.1f", x)` (`Bench.fmt`).
pub(crate) fn fmt1(x: f64) -> String {
    format!("{x:.1}")
}

/// "30 s", "5 min", "1 min 30 s" (`LeaseManager.duration`).
pub(crate) fn duration(seconds: f64) -> String {
    let s = seconds.round() as i64;
    if s < 60 {
        return format!("{s} s");
    }
    if s % 60 == 0 { format!("{} min", s / 60) } else { format!("{} min {} s", s / 60, s % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_swift() {
        assert_eq!(duration(30.0), "30 s");
        assert_eq!(duration(300.0), "5 min");
        assert_eq!(duration(90.0), "1 min 30 s");
        assert_eq!(fmt1(2.25), "2.2");
        assert_eq!(fmt1(12.0), "12.0");
        assert_eq!(mb(5 * 1_048_576 + 3), "5 MB");
    }
}
