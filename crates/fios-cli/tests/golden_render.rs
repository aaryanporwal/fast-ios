//! Text renderers fed the Swift `--json` goldens must print the Swift text
//! goldens. Skipped when the golden files are absent.

use std::path::PathBuf;

use fios_cli::commands::{core, lease, new, template};
use fios_cli::style::{Depth, Styler};
use serde_json::Value;

fn golden(rel: &str) -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/swift").join(rel);
    std::fs::read_to_string(path).ok()
}

fn pair(name: &str) -> Option<(Value, String)> {
    let json = golden(&format!("json/{name}.json"))?;
    let text = golden(&format!("text/{name}.txt"))?;
    Some((serde_json::from_str(&json).unwrap(), text))
}

fn joined(lines: &[String]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// The JSON and text goldens were captured in separate runs on a live Mac,
/// so free memory and similar figures differ; compare with digits masked.
fn masked(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| {
            let mut out = String::new();
            for c in l.chars() {
                if !c.is_ascii_digit() {
                    out.push(c);
                } else if !out.ends_with('#') {
                    out.push('#');
                }
            }
            out
        })
        .collect()
}

#[test]
fn leases_render_like_swift() {
    let Some((j, text)) = pair("leases") else { return };
    pretty_assertions::assert_eq!(masked(&joined(&lease::leases_lines(&j))), masked(&text));
}

#[test]
fn repairs_render_like_swift() {
    let Some((j, text)) = pair("repairs") else { return };
    // Swift walks a Dictionary for the "Learned for" lines, so their order
    // changes from run to run; the Rust port sorts them. Compare as a set.
    let sorted = |text: &str| {
        let (mut learned, rest): (Vec<String>, Vec<String>) =
            text.lines().map(str::to_string).partition(|l| l.starts_with("Learned for "));
        learned.sort();
        (rest, learned)
    };
    pretty_assertions::assert_eq!(sorted(&joined(&core::repairs_lines(&j))), sorted(&text));
}

#[test]
fn templates_render_like_swift() {
    let Some((j, text)) = pair("template") else { return };
    let all: Vec<Value> = j["templates"].as_array().cloned().unwrap_or_default();
    pretty_assertions::assert_eq!(joined(&template::list_lines(&all)), text);
}

#[test]
fn doctor_renders_like_swift() {
    let Some((j, text)) = pair("doctor") else { return };
    let (lines, _) = new::doctor_lines(&j, Styler::new(Depth::None));
    // The text capture ran with auto mode on, which adds the engine's
    // "automatic" check; the JSON capture ran without it.
    let text: String = text.lines().filter(|l| !l.contains("automatic: ")).map(|l| format!("{l}\n")).collect();
    pretty_assertions::assert_eq!(masked(&joined(&lines)), masked(&text));
}
