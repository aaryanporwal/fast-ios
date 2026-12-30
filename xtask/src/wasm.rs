//! `cargo xtask wasm`: compiles crates/fios-wasm for the website's app
//! checker. The result is committed, because the site's host builds with bun
//! and has no Rust. Next to it goes the git blob id of every source file it
//! was made from, so `cargo xtask check` can tell when it is out of date.

use std::path::{Path, PathBuf};

use crate::util::{self, Result, fail, usage};

const TARGET: &str = "wasm32-unknown-unknown";
const WASM: &str = "site/src/checker/fios.wasm";
const SOURCES: &str = "site/src/checker/fios.wasm.sources";
/// What the checker's answers depend on.
const INPUTS: &[&str] = &[
    "crates/fios-core/src/capability_map.rs",
    "crates/fios-core/src/catalog.rs",
    "crates/fios-core/src/never_disable.rs",
    "crates/fios-core/src/profile.rs",
    "crates/fios-inspect/src/app.rs",
    "crates/fios-inspect/src/macho.rs",
    "crates/fios-wasm/src/files.rs",
    "crates/fios-wasm/src/lib.rs",
    "crates/fios-wasm/src/report.rs",
    "data/capabilities.toml",
    "data/catalog.toml",
];

pub fn run(args: &[String]) -> Result {
    if let Some(other) = args.first() {
        return Err(usage(format!("wasm has no option `{other}`")));
    }
    util::run(util::cmd("rustup").args(["target", "add", TARGET]))?;
    // Panic messages hold source paths: keep this computer's folders out.
    let mut flags = format!("--remap-path-prefix={}=/fast-ios", util::root().display());
    if let Some(home) = std::env::home_dir() {
        flags = format!("--remap-path-prefix={}=/home {flags}", home.display());
    }
    util::run(
        util::cmd("cargo")
            .args(["build", "--locked", "--profile", "wasm", "-p", "fios-wasm", "--target", TARGET])
            .env("RUSTFLAGS", flags),
    )?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| util::root().join("target"));
    let built = target.join(TARGET).join("wasm/fios_wasm.wasm");
    write(WASM, &std::fs::read(&built).map_err(|e| fail(format!("cannot read {}: {e}", built.display())))?)?;
    write(SOURCES, sources()?.as_bytes())
}

/// Fails when a source changed after the committed file was made.
pub fn check() -> Result {
    let committed = std::fs::read_to_string(util::root().join(SOURCES)).unwrap_or_default();
    if committed == sources()? {
        return Ok(());
    }
    Err(fail(format!("{WASM} is out of date. Run: cargo xtask wasm")))
}

/// One `<git blob id>  <path>` line per input.
fn sources() -> Result<String> {
    let ids = util::output(util::cmd("git").args(["hash-object", "--"]).args(INPUTS))?;
    Ok(ids.lines().zip(INPUTS).map(|(id, path)| format!("{id}  {path}\n")).collect())
}

fn write(path: impl AsRef<Path>, bytes: &[u8]) -> Result {
    let path = util::root().join(path);
    std::fs::write(&path, bytes).map_err(|e| fail(format!("cannot write {}: {e}", path.display())))
}
