//! `fast-ios apps [why <project> | add <app> --project <folder> | clear [<fingerprint>]]`

use serde_json::Value;

use fios_core::Result;
use fios_core::json::date;

use super::{arr, s};
use crate::context::Ctx;
use crate::errors::exit;
use crate::style::Styler;
use crate::{args, output, style};

/// "2.1 GB" from 1 GB up, else "640 MB".
fn size(v: Option<&Value>) -> String {
    let bytes = v.and_then(Value::as_i64).unwrap_or(0);
    if bytes >= 1_073_741_824 {
        format!("{:.1} GB", bytes as f64 / 1_073_741_824.0)
    } else {
        format!("{} MB", bytes / 1_048_576)
    }
}

/// "12 s ago", "5 min ago", "1 hour ago", "3 days ago" (`AppCache.ago`).
pub fn ago(when: &date::Date, now: &date::Date) -> String {
    let s = (*now - *when).num_seconds().max(0);
    match s {
        0..60 => format!("{s} s ago"),
        60..3600 => format!("{} min ago", s / 60),
        3600..172_800 => {
            if s / 3600 == 1 {
                "1 hour ago".into()
            } else {
                format!("{} hours ago", s / 3600)
            }
        }
        _ => format!("{} days ago", s / 86_400),
    }
}

/// The apps tool's output in words.
pub fn lines(result: &Value, verbose: bool, st: Styler, now: &date::Date) -> Vec<String> {
    let action = result.get("action").and_then(Value::as_str).unwrap_or("list");
    let apps = arr(result, "apps");
    let mut out = Vec::new();
    match action {
        "list" => {
            if apps.is_empty() {
                out.push(s(result, "message").to_string());
                return out;
            }
            out.push(format!(
                "Stored apps ({} of {}, most recently used first):",
                size(result.get("totalBytes")),
                size(result.get("maxBytes"))
            ));
            for a in apps {
                let when = |key: &str| {
                    a.get(key).and_then(Value::as_str).and_then(date::parse).map(|d| ago(&d, now)).unwrap_or("?".into())
                };
                let kind = if s(a, "kind") == "expo" { "native code" } else { "every file" };
                let fingerprint: String = s(a, "fingerprint").chars().take(12).collect();
                out.push(format!(
                    "  {}  {}  {}  {}",
                    st.bold(&fingerprint),
                    s(a, "appName"),
                    s(a, "configuration"),
                    size(a.get("sizeBytes"))
                ));
                out.push(st.dim(&format!(
                    "      {} · keyed by {kind} · built {} · used {}",
                    s(a, "projectName"),
                    when("builtAt"),
                    when("lastUsedAt")
                )));
            }
            out.push(st.dim(
                "Why a project misses: `fast-ios apps why <project>`. Remove: `fast-ios apps clear [<fingerprint>]`.",
            ));
        }
        "why" => {
            out.push(s(result, "message").to_string());
            let why = result.get("why").filter(|w| !w.is_null());
            if verbose && why.is_some() {
                let why = why.unwrap_or(&Value::Null);
                for key in ["changed", "added", "removed"] {
                    for name in arr(why, key).iter().filter_map(Value::as_str) {
                        out.push(format!("  {key}: {name}"));
                    }
                }
            } else if why.map(|w| arr(w, "changed").len()).unwrap_or(0) > 8 {
                out.push(st.dim("Every input: add --verbose."));
            }
        }
        _ => out.push(s(result, "message").to_string()),
    }
    out
}

pub async fn run(ctx: &Ctx, words: &[String]) -> Result<i32> {
    args::check_flags("apps", words)?;
    let result = super::core::call_tool(ctx, "apps", words).await?;
    output::lines(lines(&result, ctx.verbose, style::out(), &date::now()));
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages() {
        let now = date::parse("2026-12-03T12:00:00Z").unwrap();
        let at = |s: &str| date::parse(s).unwrap();
        assert_eq!(ago(&at("2026-12-03T11:59:50Z"), &now), "10 s ago");
        assert_eq!(ago(&at("2026-12-03T11:00:00Z"), &now), "1 hour ago");
        assert_eq!(ago(&at("2026-12-01T12:00:00Z"), &now), "2 days ago");
    }

    #[test]
    fn list_in_words() {
        let now = date::parse("2026-12-03T12:00:00Z").unwrap();
        let r = serde_json::json!({"action": "list", "totalBytes": 2147483648i64, "maxBytes": 10737418240i64, "apps": [
            {"fingerprint": "abcdef0123456789", "appName": "MyApp", "configuration": "Debug", "sizeBytes": 104857600,
             "projectName": "MyApp", "kind": "files", "builtAt": "2026-12-03T11:55:00Z", "lastUsedAt": "2026-12-03T11:59:00Z"}]});
        let text = lines(&r, false, Styler::PLAIN, &now);
        assert_eq!(text[0], "Stored apps (2.0 GB of 10.0 GB, most recently used first):");
        assert_eq!(text[1], "  abcdef012345  MyApp  Debug  100 MB");
        assert_eq!(text[2], "      MyApp · keyed by every file · built 5 min ago · used 1 min ago");
    }
}
