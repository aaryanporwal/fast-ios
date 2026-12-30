//! The website's "try it on your app" checker: the command's own app reading
//! (fios-inspect) and rules (fios-core), compiled to WebAssembly by
//! `cargo xtask wasm`. It runs in the visitor's browser; no app is uploaded.
//!
//! JavaScript (`site/src/checker/engine.ts`) drives it through these calls:
//!
//! 1. `start()`, with the app's name on the first line of the input and one
//!    path inside the app per further line.
//! 2. `check()`: the output is `{"need": [paths]}` until every file the
//!    rules look at was given with `add_file()`, then `{"report": …}` or
//!    `{"error": …}`.
//!
//! Text and bytes cross through two buffers: `input(len)` makes room and
//! returns where to write; `output_ptr()` and `output_len()` say where the
//! answer is.

mod files;
mod report;

use std::sync::{Mutex, MutexGuard, PoisonError};

use files::GivenFiles;
use fios_core::profile::AppFacts;
use serde_json::{Value, json};

struct State {
    input: Vec<u8>,
    output: String,
    app: String,
    files: GivenFiles,
}

static STATE: Mutex<State> =
    Mutex::new(State { input: Vec::new(), output: String::new(), app: String::new(), files: GivenFiles::new() });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Makes the input buffer `len` bytes long and returns its address.
#[unsafe(no_mangle)]
pub extern "C" fn input(len: usize) -> *mut u8 {
    let mut s = state();
    s.input = vec![0; len];
    s.input.as_mut_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn output_ptr() -> *const u8 {
    state().output.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn output_len() -> usize {
    state().output.len()
}

/// Starts on a new app. Input: its name, then one path per line.
#[unsafe(no_mangle)]
pub extern "C" fn start() {
    let mut s = state();
    let text = String::from_utf8_lossy(&std::mem::take(&mut s.input)).into_owned();
    let mut lines = text.lines();
    s.app = lines.next().unwrap_or_default().to_string();
    s.files = GivenFiles::with_paths(lines);
}

/// Gives one needed file. Input: its path (`path_len` bytes), then its bytes.
#[unsafe(no_mangle)]
pub extern "C" fn add_file(path_len: usize) {
    let mut s = state();
    let input = std::mem::take(&mut s.input);
    let Some((path, bytes)) = input.split_at_checked(path_len) else { return };
    s.files.add(&String::from_utf8_lossy(path), bytes);
}

/// Checks the app; see the module text for the output.
#[unsafe(no_mangle)]
pub extern "C" fn check() {
    let mut s = state();
    let facts = fios_inspect::inspect_files(&s.app, &s.files);
    let need = s.files.take_needed();
    let answer = if need.is_empty() { answer(&s.app, facts) } else { json!({ "need": need }) };
    s.output = answer.to_string();
}

fn answer(app: &str, facts: Option<AppFacts>) -> Value {
    match facts {
        Some(facts) => json!({ "report": report::report(&facts), "facts": facts }),
        None => json!({ "error": format!("{app} has no readable Info.plist.") }),
    }
}

/// The report for facts read earlier (the page's example). Input: an
/// `AppFacts` as JSON.
#[unsafe(no_mangle)]
pub extern "C" fn check_facts() {
    let mut s = state();
    let input = std::mem::take(&mut s.input);
    s.output = match serde_json::from_slice::<AppFacts>(&input) {
        Ok(facts) => json!({ "report": report::report(&facts) }),
        Err(e) => json!({ "error": e.to_string() }),
    }
    .to_string();
}
