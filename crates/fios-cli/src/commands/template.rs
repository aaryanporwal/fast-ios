//! `fast-ios template [--build | --remove] [--runtime] [--device-type]`.

use serde_json::Value;

use fios_core::Result;

use super::{boolean, fmt1, num, s};
use crate::context::Ctx;
use crate::errors::exit;
use crate::{args, engine, output};

fn built_in(t: &Value, prefix: &str) -> String {
    num(t, "buildSeconds").map(|x| format!("{prefix}{} s", fmt1(x))).unwrap_or_default()
}

/// One TemplateRecord per line.
pub fn list_lines(all: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    if all.is_empty() {
        out.push(
            "No templates. The first cold `run` or `lease` builds one in the background; or run `fast-ios template --build`."
                .to_string(),
        );
    }
    for t in all {
        let set = if s(t, "deviceSet").is_empty() { "default set" } else { s(t, "deviceSet") };
        let ready = if boolean(t, "ready") == Some(true) { "ready" } else { "building" };
        out.push(format!("{} · {ready} · {} · {set}{}", s(t, "name"), s(t, "udid"), built_in(t, " · built in ")));
    }
    out
}

pub async fn run(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let f = args::checked("template", words)?;
    if f.has("--build") || f.has("--remove") {
        let (runtime, device_type) =
            engine::resolve_target(ctx, f.value("--runtime").as_deref(), f.value("--device-type").as_deref()).await?;
        if f.has("--remove") {
            engine::template_remove(ctx, &runtime, &device_type, &output::progress).await?;
        } else {
            let rec = engine::template_build(ctx, &runtime, &device_type, &output::progress).await?;
            if ctx.json {
                output::json(&rec);
            } else {
                output::line(format!(
                    "Template {} ({}) ready{}.",
                    s(&rec, "name"),
                    s(&rec, "udid"),
                    built_in(&rec, " in ")
                ));
            }
            return Ok(exit::OK);
        }
    }
    let all = engine::template_list(ctx).await?;
    if ctx.json {
        output::json(&serde_json::json!({"schemaVersion": fios_core::SCHEMA_VERSION, "templates": all}));
        return Ok(exit::OK);
    }
    output::lines(list_lines(&all));
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_in_words() {
        let t = serde_json::json!({"name": "iPhone 18 Pro", "udid": "U", "deviceSet": "", "ready": true, "buildSeconds": 41.25});
        assert_eq!(list_lines(&[t]), vec!["iPhone 18 Pro · ready · U · default set · built in 41.2 s"]);
        assert!(list_lines(&[])[0].starts_with("No templates."));
    }
}
