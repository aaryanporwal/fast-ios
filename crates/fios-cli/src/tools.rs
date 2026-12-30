//! The MCP tools' arguments, as the CLI needs them: which `--kebab-case`
//! flags each command accepts on top of its help table, and how `--json`
//! maps a command line onto the tool's arguments
//! (`fast-ios <name> <positional…> --flag value --json`).
//!
//! The names, types, required lists and positionals are the Swift tools'
//! input schemas. The tool handlers themselves live in fios-mcp.

use serde_json::{Map, Value};

use fios_core::FiosError;

/// A JSON Schema type of a tool argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgType {
    Str,
    Boolean,
    Integer,
    Number,
    /// An array of strings (repeatable flag).
    Array,
}

/// One tool's input.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub args: Vec<(&'static str, ArgType)>,
    pub required: Vec<&'static str>,
    /// CLI positional arguments, in order, mapped to these argument names.
    pub positional: Vec<&'static str>,
}

impl ToolSpec {
    pub fn arg(&self, name: &str) -> Option<ArgType> {
        self.args.iter().find(|(n, _)| *n == name).map(|(_, t)| *t)
    }
}

use ArgType::{Array, Boolean, Integer, Number, Str};

const CACHE_ARGS: [(&str, ArgType); 5] =
    [("build", Str), ("builtApp", Str), ("configuration", Str), ("variant", Str), ("buildTimeout", Str)];

/// Every tool, in `tools/list` order.
pub fn all() -> &'static [ToolSpec] {
    static TABLE: std::sync::OnceLock<Vec<ToolSpec>> = std::sync::OnceLock::new();
    TABLE.get_or_init(build)
}

fn t(
    name: &'static str,
    args: &[(&'static str, ArgType)],
    required: &[&'static str],
    positional: &[&'static str],
) -> ToolSpec {
    ToolSpec { name, args: args.to_vec(), required: required.to_vec(), positional: positional.to_vec() }
}

fn build() -> Vec<ToolSpec> {
    let ds = ("deviceSet", Str);
    let mut shot_args = vec![
        ("app", Str),
        ("udid", Str),
        ("url", Str),
        ("wait", Str),
        ("timeout", Integer),
        ("out", Str),
        ("noTree", Boolean),
        ("noSession", Boolean),
        ("maxWidth", Integer),
        ("scale", Number),
        ("grant", Array),
        ("noRelaunch", Boolean),
        ("tap", Array),
        ("steps", Array),
        ("fresh", Boolean),
        ("cleanStatusBar", Boolean),
        ("jpeg", Boolean),
        ("frame", Boolean),
        ds,
    ];
    shot_args.extend(CACHE_ARGS);
    let mut run_args = vec![
        ("app", Str),
        ("folder", Str),
        ("url", Str),
        ("keep", Array),
        ("grant", Array),
        ("runtime", Str),
        ("deviceType", Str),
        ("ttl", Str),
        ("simulator", Str),
        ("noLaunch", Boolean),
        ("maxPressure", Str),
        ("waitForMemory", Str),
        ("timeout", Str),
        ("environment", Str),
        ds,
    ];
    run_args.extend(CACHE_ARGS);
    vec![
        t("status", &[ds], &[], &[]),
        t("profile", &[("app", Str), ("keep", Array)], &["app"], &["app"]),
        t(
            "slim",
            &[
                ("simulator", Str),
                ("app", Str),
                ("keep", Array),
                ("full", Boolean),
                ("strict", Boolean),
                ("boot", Boolean),
                ds,
            ],
            &["simulator"],
            &["simulator"],
        ),
        t("off", &[("simulator", Str), ("boot", Boolean), ds], &["simulator"], &["simulator"]),
        t("measure", &[("simulator", Str), ds], &["simulator"], &["simulator"]),
        t("catalog", &[], &[], &[]),
        t(
            "lease",
            &[
                ("app", Str),
                ("keep", Array),
                ("full", Boolean),
                ("runtime", Str),
                ("deviceType", Str),
                ("ttl", Str),
                ("owner", Str),
                ("pid", Integer),
                ("waitForMemory", Str),
                ("timeout", Str),
                ("needMb", Integer),
                ("reserveMb", Integer),
                ("maxPressure", Str),
                ("allowExisting", Boolean),
                ("udid", Str),
                ("environment", Str),
                ds,
            ],
            &[],
            &[],
        ),
        t("release", &[("udid", Str), ("shutdown", Boolean), ds], &["udid"], &["udid"]),
        t("leases", &[ds], &[], &[]),
        t(
            "fold",
            &[("simulator", Str), ("position", Str), ("angle", Number), ("orientation", Str), ds],
            &["simulator"],
            &["simulator", "position"],
        ),
        t(
            "heal",
            &[
                ("simulator", Str),
                ("app", Str),
                ("seconds", Integer),
                ("cooldown", Integer),
                ("maxRepairs", Integer),
                ds,
            ],
            &["simulator", "app", "seconds"],
            &["simulator"],
        ),
        t("repairs", &[("udid", Str), ("bundleId", Str), ("limit", Integer)], &[], &[]),
        ToolSpec { name: "shot", args: shot_args, required: vec!["app"], positional: vec![] },
        ToolSpec { name: "run", args: run_args, required: vec![], positional: vec![] },
        t(
            "apps",
            &[
                ("action", Str),
                ("target", Str),
                ("project", Str),
                ("configuration", Str),
                ("variant", Str),
                ("buildSeconds", Number),
            ],
            &[],
            &["action", "target"],
        ),
        t(
            "pool",
            &[
                ("size", Integer),
                ("app", Str),
                ("full", Boolean),
                ("runtime", Str),
                ("deviceType", Str),
                ("maxPressure", Str),
                ("timeout", Str),
                ("idle", Str),
                ds,
            ],
            &["size"],
            &[],
        ),
        t("doctor", &[], &[], &[]),
    ]
}

/// The tool called `name`.
pub fn named(name: &str) -> Option<&'static ToolSpec> {
    all().iter().find(|t| t.name == name)
}

/// Tool names, in `tools/list` order.
pub fn names() -> Vec<&'static str> {
    all().iter().map(|t| t.name).collect()
}

/// `maxRepairs` -> `max-repairs`.
pub fn kebab(camel: &str) -> String {
    let mut s = String::new();
    for c in camel.chars() {
        if c.is_uppercase() {
            s.push('-');
            s.extend(c.to_lowercase());
        } else {
            s.push(c);
        }
    }
    s
}

/// `max-repairs` -> `maxRepairs`.
pub fn camel_case(kebab: &str) -> String {
    let mut parts = kebab.split('-').filter(|p| !p.is_empty());
    let mut out = parts.next().unwrap_or("").to_string();
    for p in parts {
        let mut chars = p.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// The tool's arguments from a parsed command line:
/// `--app X --keep a --keep b --boot sim` ->
/// `{"app": "X", "keep": ["a","b"], "boot": true, "simulator": "sim"}`.
/// `--some-flag` maps to `someFlag`; positionals map in order.
pub fn arguments(tool: &ToolSpec, p: &crate::args::Parsed) -> Result<Map<String, Value>, FiosError> {
    let mut out = Map::new();
    for (name, kind) in &tool.args {
        if tool.positional.contains(name) {
            continue;
        }
        let flag = format!("--{}", kebab(name));
        let key = name.to_string();
        match kind {
            Boolean => {
                if p.has(&flag) {
                    out.insert(key, Value::Bool(true));
                }
            }
            Array => {
                let values = p.values(&flag);
                if !values.is_empty() {
                    out.insert(key, Value::Array(values.into_iter().map(Value::String).collect()));
                }
            }
            Integer => {
                if let Some(v) = p.value(&flag) {
                    let Some(n) = parse_int(&v) else {
                        return Err(FiosError::usage(format!("{flag} needs a whole number.")));
                    };
                    out.insert(key, Value::from(n));
                }
            }
            Number => {
                if let Some(v) = p.value(&flag) {
                    let Some(n) = parse_double(&v) else {
                        return Err(FiosError::usage(format!("{flag} needs a number.")));
                    };
                    // Swift kept a parsed number as a double: 7 became 7.0, written `7`.
                    out.insert(key, serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null));
                }
            }
            Str => {
                // `--env staging` is short for `--environment staging`.
                let v = p.value(&flag).or_else(|| (*name == "environment").then(|| p.value("--env")).flatten());
                if let Some(v) = v {
                    out.insert(key, Value::String(v));
                }
            }
        }
    }
    if tool.name == "shot" {
        let steps = p.shot_steps();
        // Only taps: the older argument, and the older result.
        if steps.iter().any(|(flag, _)| *flag != "--tap") {
            out.remove("tap");
            out.insert("steps".into(), steps.iter().map(|(flag, v)| crate::args::step_text(flag, v)).collect());
        }
    }
    for (key, value) in tool.positional.iter().zip(p.positional()) {
        out.insert((*key).to_string(), Value::String(value));
    }
    Ok(out)
}

/// The required-argument check of `callFromCLI`, in CLI words.
pub fn check_required(tool: &ToolSpec, args: &Map<String, Value>) -> Result<(), FiosError> {
    for key in &tool.required {
        if !args.contains_key(*key) {
            let what =
                if tool.positional.contains(key) { format!("<{key}>") } else { format!("--{} <{key}>", kebab(key)) };
            return Err(FiosError::invalid(format!(
                "`fast-ios {}` needs {what}. Nothing was changed. See `fast-ios {} --help`.",
                tool.name, tool.name
            )));
        }
    }
    Ok(())
}

/// Swift's `Int64(text)`: optional sign, decimal digits only.
pub fn parse_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Swift's `Double(text)`: a decimal number, `inf` or `nan`; no spaces.
pub fn parse_double(text: &str) -> Option<f64> {
    if text.is_empty() || text.trim() != text {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<std::string::String> {
        w.iter().map(|s| s.to_string()).collect()
    }

    fn parsed(command: &str, w: &[&str]) -> crate::args::Parsed {
        crate::args::Parsed::of(command, &words(w)).unwrap()
    }

    #[test]
    fn cli_words_map_onto_tool_arguments() {
        let shot = named("shot").unwrap();
        let p = parsed("shot", &["--app", "A.app", "--no-tree", "--timeout", "7", "--json"]);
        assert_eq!(
            Value::Object(arguments(shot, &p).unwrap()),
            serde_json::json!({"app": "A.app", "noTree": true, "timeout": 7})
        );
        let p = parsed("shot", &["--app", "A", "--tap", "Go", "--tap", "On"]);
        assert_eq!(Value::Object(arguments(shot, &p).unwrap()), serde_json::json!({"app": "A", "tap": ["Go", "On"]}));
        let p = parsed("shot", &["--app", "A", "--hold", "B for 2", "--tap", "Go", "--swipe", "up", "--hold=1,2"]);
        assert_eq!(
            Value::Object(arguments(shot, &p).unwrap()),
            serde_json::json!({"app": "A", "steps": ["hold B for 2", "tap Go", "swipe up", "hold 1,2"]})
        );
        let p = parsed("shot", &["--timeout", "x"]);
        assert!(matches!(arguments(shot, &p), Err(FiosError::Usage(_))));
    }

    #[test]
    fn positionals_and_repeats() {
        let slim = named("slim").unwrap();
        let p = parsed("slim", &["booted", "--keep", "a", "--keep", "b", "--boot"]);
        assert_eq!(
            Value::Object(arguments(slim, &p).unwrap()),
            serde_json::json!({"simulator": "booted", "keep": ["a", "b"], "boot": true})
        );
        let lease = named("lease").unwrap();
        let p = parsed("lease", &["--need-mb", "100", "--owner", "me", "--allow-existing", "--env", "staging"]);
        assert_eq!(
            Value::Object(arguments(lease, &p).unwrap()),
            serde_json::json!({"needMb": 100, "owner": "me", "allowExisting": true, "environment": "staging"})
        );
    }

    #[test]
    fn required_in_cli_words() {
        let shot = named("shot").unwrap();
        let err = check_required(shot, &Map::new()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "`fast-ios shot` needs --app <app>. Nothing was changed. See `fast-ios shot --help`."
        );
        let release = named("release").unwrap();
        assert!(check_required(release, &Map::new()).unwrap_err().to_string().contains("needs <udid>"));
    }

    #[test]
    fn seventeen_tools() {
        assert_eq!(all().len(), 17);
        assert_eq!(kebab("maxRepairs"), "max-repairs");
        assert_eq!(camel_case("device-set"), "deviceSet");
    }
}
