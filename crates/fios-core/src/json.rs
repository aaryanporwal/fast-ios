//! JSON exactly as the Swift fast-ios wrote it.
//!
//! `--json` output, MCP `structuredContent` and the state files are a public
//! interface. Swift's `JSONEncoder` with `.sortedKeys` and
//! `.withoutEscapingSlashes` sorts object keys, never escapes `/`, writes
//! integral doubles without a fraction and, when pretty, separates keys with
//! `" : "` and indents by two spaces. [`to_string`] and [`to_string_pretty`]
//! reproduce that byte for byte so golden files from the Swift binary match.
//!
//! Always encode through these functions, never `serde_json::to_string`
//! directly: another crate in the build can turn on serde_json's
//! `preserve_order` feature, which would silently unsort the keys.

use serde::Serialize;
use serde_json::Value;

/// Bumped only when a field is renamed or removed. Add fields freely.
pub const SCHEMA_VERSION: i64 = 1;

/// Any JSON value. Tool arguments, schemas, MCP messages.
pub type JsonValue = Value;

/// Compact JSON, sorted keys: `{"a":1,"b":[true,null]}`.
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String, serde_json::Error> {
    let v = serde_json::to_value(value)?;
    let mut out = String::new();
    write_value(&mut out, &v, None);
    Ok(out)
}

/// Pretty JSON in Swift's layout: two-space indent, `"key" : value`.
pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> Result<String, serde_json::Error> {
    let v = serde_json::to_value(value)?;
    let mut out = String::new();
    write_value(&mut out, &v, Some(0));
    Ok(out)
}

/// Serializes into a [`Value`]. Convenience for MCP `structuredContent`.
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, serde_json::Error> {
    serde_json::to_value(value)
}

/// `indent`: `None` for compact output, `Some(level)` for pretty output.
fn write_value(out: &mut String, v: &Value, indent: Option<usize>) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => write_number(out, n),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            if items.is_empty() {
                // Swift's pretty printer leaves an empty line inside: `[\n\n  ]`.
                match indent {
                    Some(level) => {
                        out.push_str("[\n");
                        newline(out, level);
                        out.push(']');
                    }
                    None => out.push_str("[]"),
                }
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Some(level) = indent {
                    newline(out, level + 1);
                    write_value(out, item, Some(level + 1));
                } else {
                    write_value(out, item, None);
                }
            }
            if let Some(level) = indent {
                newline(out, level);
            }
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                // Swift's pretty printer leaves an empty line inside: `[\n\n  ]`.
                match indent {
                    Some(level) => {
                        out.push_str("{\n");
                        newline(out, level);
                        out.push('}');
                    }
                    None => out.push_str("{}"),
                }
                return;
            }
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Some(level) = indent {
                    newline(out, level + 1);
                    write_string(out, key);
                    out.push_str(" : ");
                    write_value(out, &map[*key], Some(level + 1));
                } else {
                    write_string(out, key);
                    out.push(':');
                    write_value(out, &map[*key], None);
                }
            }
            if let Some(level) = indent {
                newline(out, level);
            }
            out.push('}');
        }
    }
}

fn newline(out: &mut String, level: usize) {
    out.push('\n');
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn write_number(out: &mut String, n: &serde_json::Number) {
    if let Some(i) = n.as_i64() {
        out.push_str(&i.to_string());
    } else if let Some(u) = n.as_u64() {
        out.push_str(&u.to_string());
    } else if let Some(f) = n.as_f64() {
        // Swift writes 2.0 as `2` and 0.5 as `0.5`.
        if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
            out.push_str(&format!("{}", f as i64));
        } else {
            out.push_str(&format!("{f}"));
        }
    }
}

fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Dates in fast-ios files.
///
/// Swift wrote most dates with `.iso8601` (`2026-12-03T05:08:05Z`, whole
/// seconds) and the app cache with milliseconds. A few files used Swift's
/// default, seconds since 2001-01-01 as a number. Readers accept all three;
/// writers produce ISO 8601.
pub mod date {
    use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub type Date = DateTime<Utc>;

    /// Seconds between 1970-01-01 and 2001-01-01, Swift's reference date.
    pub const SWIFT_REFERENCE_EPOCH: i64 = 978_307_200;

    pub fn now() -> Date {
        Utc::now()
    }

    /// `2026-12-03T05:08:05Z`
    pub fn format(d: &Date) -> String {
        d.to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    /// `2026-12-03T05:08:05.123Z`
    pub fn format_millis(d: &Date) -> String {
        d.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    pub fn parse(text: &str) -> Option<Date> {
        DateTime::parse_from_rfc3339(text).ok().map(|d| d.with_timezone(&Utc))
    }

    /// Swift's default `Date` encoding: seconds since 2001-01-01.
    pub fn from_swift_reference(seconds: f64) -> Date {
        let unix = seconds + SWIFT_REFERENCE_EPOCH as f64;
        let secs = unix.floor() as i64;
        let nanos = ((unix - secs as f64) * 1e9) as u32;
        Utc.timestamp_opt(secs, nanos).single().unwrap_or_default()
    }

    /// Seconds since 1970 as a float, as `ProcessRef.startTime` stores it.
    pub fn from_unix_f64(seconds: f64) -> Date {
        let secs = seconds.floor() as i64;
        let nanos = ((seconds - secs as f64) * 1e9) as u32;
        Utc.timestamp_opt(secs, nanos).single().unwrap_or_default()
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Text(String),
        Number(f64),
    }

    fn from_raw<E: Error>(raw: Raw) -> Result<Date, E> {
        match raw {
            Raw::Text(t) => parse(&t).ok_or_else(|| E::custom(format!("not an ISO 8601 date: {t}"))),
            Raw::Number(n) => Ok(from_swift_reference(n)),
        }
    }

    /// `#[serde(with = "fios_core::json::date::iso")]`: whole seconds.
    pub mod iso {
        use super::*;
        pub fn serialize<S: Serializer>(d: &Date, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_str(&format(d))
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Date, D::Error> {
            from_raw(Raw::deserialize(d)?)
        }
    }

    /// `#[serde(with = "fios_core::json::date::iso_millis")]`: milliseconds (app cache).
    pub mod iso_millis {
        use super::*;
        pub fn serialize<S: Serializer>(d: &Date, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_str(&format_millis(d))
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Date, D::Error> {
            from_raw(Raw::deserialize(d)?)
        }
    }

    /// `Option<Date>`, whole seconds. Pair with `#[serde(default)]`.
    pub mod iso_opt {
        use super::*;
        pub fn serialize<S: Serializer>(d: &Option<Date>, s: S) -> Result<S::Ok, S::Error> {
            match d {
                Some(d) => s.serialize_str(&format(d)),
                None => s.serialize_none(),
            }
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Date>, D::Error> {
            match Option::<Raw>::deserialize(d)? {
                Some(raw) => from_raw(raw).map(Some),
                None => Ok(None),
            }
        }
    }

    /// `HashMap<String, Date>` / `BTreeMap<String, Date>`, whole seconds.
    pub mod iso_map {
        use super::*;
        use std::collections::BTreeMap;
        pub fn serialize<S: Serializer>(m: &BTreeMap<String, Date>, s: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut map = s.serialize_map(Some(m.len()))?;
            for (k, v) in m {
                map.serialize_entry(k, &format(v))?;
            }
            map.end()
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Date>, D::Error> {
            let raw = BTreeMap::<String, Raw>::deserialize(d)?;
            raw.into_iter().map(|(k, v)| from_raw(v).map(|d| (k, d))).collect()
        }
    }

    /// `Option<BTreeMap<String, Date>>`. Pair with `#[serde(default)]`.
    pub mod iso_map_opt {
        use super::*;
        use std::collections::BTreeMap;
        pub fn serialize<S: Serializer>(m: &Option<BTreeMap<String, Date>>, s: S) -> Result<S::Ok, S::Error> {
            match m {
                Some(m) => iso_map::serialize(m, s),
                None => s.serialize_none(),
            }
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<BTreeMap<String, Date>>, D::Error> {
            match Option::<BTreeMap<String, Raw>>::deserialize(d)? {
                Some(raw) => {
                    raw.into_iter().map(|(k, v)| from_raw(v).map(|d| (k, d))).collect::<Result<_, _>>().map(Some)
                }
                None => Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compact_sorts_keys_and_keeps_slashes() {
        let v = json!({"b": 1, "a": "x/y", "c": [1.0, 0.5, null]});
        assert_eq!(to_string(&v).unwrap(), r#"{"a":"x/y","b":1,"c":[1,0.5,null]}"#);
    }

    #[test]
    fn pretty_matches_swift_layout() {
        let v = json!({"schemaVersion": 1, "list": [{"k": true}], "empty": []});
        let expected =
            "{\n  \"empty\" : [\n\n  ],\n  \"list\" : [\n    {\n      \"k\" : true\n    }\n  ],\n  \"schemaVersion\" : 1\n}";
        assert_eq!(to_string_pretty(&v).unwrap(), expected);
    }

    #[test]
    fn dates_read_all_three_forms() {
        use date::*;
        assert_eq!(format(&parse("2026-12-03T05:08:05Z").unwrap()), "2026-12-03T05:08:05Z");
        assert_eq!(format(&parse("2026-12-03T05:08:05.250Z").unwrap()), "2026-12-03T05:08:05Z");
        // 2001-01-01 + 0 s
        assert_eq!(format(&from_swift_reference(0.0)), "2001-01-01T00:00:00Z");
    }
}
