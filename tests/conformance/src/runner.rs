//! Running a golden case and comparing values.

use std::path::Path;

use serde_json::Value;

use crate::{Case, Output, Sandbox, Vars};

/// Placeholder values for `bin`: its version, and the optional simulator
/// and app from the environment.
pub fn vars(bin: &Path) -> Vars {
    let out = Sandbox::new(bin).run(&["--version"]);
    let version = out.stdout.split_whitespace().nth(1).map(str::to_owned);
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    Vars { set: String::new(), version, udid: var("FASTIOS_CONFORMANCE_UDID"), app: var("FASTIOS_CONFORMANCE_APP") }
}

/// Runs `case` the way its golden file was captured. Err is the reason the
/// case is skipped (a placeholder without a value).
pub fn run_case(bin: &Path, golden: &Path, case: &Case, vars: &Vars) -> Result<(Sandbox, Output), String> {
    let sandbox = Sandbox::with_golden_state(bin, golden);
    let vars = Vars { set: sandbox.device_set().to_string_lossy().into_owned(), ..vars.clone() };
    let skip = |why: &str| format!("{}: skipped, needs {why}", case.key);
    let args = case.args.iter().map(|a| vars.fill(a)).collect::<Result<Vec<_>, _>>().map_err(skip)?;
    let env = case
        .env
        .iter()
        .map(|(k, v)| vars.fill(v).map(|v| (k.clone(), v)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(skip)?;
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = sandbox.run_with(&refs, &env);
    Ok((sandbox, out))
}

/// The paths where two JSON values differ, for json-exact cases.
pub fn json_value_diff(golden: &Value, actual: &Value) -> Vec<String> {
    let mut out = Vec::new();
    walk(golden, actual, "$", &mut out);
    out
}

fn walk(g: &Value, a: &Value, path: &str, out: &mut Vec<String>) {
    match (g, a) {
        (Value::Object(go), Value::Object(ao)) => {
            for k in go.keys().filter(|k| !ao.contains_key(*k)) {
                out.push(format!("{path}.{k}: missing"));
            }
            for k in ao.keys().filter(|k| !go.contains_key(*k)) {
                out.push(format!("{path}.{k}: not in the golden file"));
            }
            for (k, gv) in go {
                if let Some(av) = ao.get(k) {
                    walk(gv, av, &format!("{path}.{k}"), out);
                }
            }
        }
        (Value::Array(ga), Value::Array(aa)) if ga.len() == aa.len() => {
            for (i, (gv, av)) in ga.iter().zip(aa).enumerate() {
                walk(gv, av, &format!("{path}[{i}]"), out);
            }
        }
        (Value::Array(ga), Value::Array(aa)) => {
            out.push(format!("{path}: {} elements in the golden file, {} here", ga.len(), aa.len()));
        }
        (Value::Number(gn), Value::Number(an)) if gn.as_f64() == an.as_f64() => {}
        _ if g == a => {}
        _ => {
            let short = |v: &Value| {
                let s = v.to_string();
                if s.len() > 160 { format!("{}...", s.chars().take(160).collect::<String>()) } else { s }
            };
            out.push(format!("{path}: {} in the golden file, {} here", short(g), short(a)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn value_diffs() {
        let g = json!({"a": [1, 2], "b": {"c": "x"}, "n": 1});
        assert!(json_value_diff(&g, &json!({"a": [1, 2], "b": {"c": "x"}, "n": 1.0})).is_empty());
        let d = json_value_diff(&g, &json!({"a": [1], "b": {"c": "y"}, "m": 1}));
        assert_eq!(d.len(), 4, "{d:?}");
    }
}
