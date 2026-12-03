//! The only place in fast-ios that writes to stdout (and the CLI's stderr
//! lines). stdout is the JSON output and the MCP channel, so nothing else may
//! print: `clippy::print_stdout` is denied in every other module and crate.
//!
//! Writes go through anstream, which passes the escape codes the style layer
//! chose through, and strips any that slip in when the stream gets no
//! colour. A closed pipe (`fast-ios status | head -1`) ends output quietly.

use std::io::Write;

use anstream::{AutoStream, ColorChoice};
use serde_json::Value;

use crate::style::{self, Depth};

fn choice(depth: Depth) -> ColorChoice {
    if depth == Depth::None { ColorChoice::Never } else { ColorChoice::Always }
}

fn write_out(text: &str) {
    let mut out = AutoStream::new(std::io::stdout().lock(), choice(style::out().depth));
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn write_err(text: &str) {
    let mut err = AutoStream::new(std::io::stderr().lock(), choice(style::err().depth));
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

/// One line on stdout (Swift's `print`).
pub fn line(text: impl AsRef<str>) {
    let mut s = text.as_ref().to_string();
    s.push('\n');
    write_out(&s);
}

/// Text on stdout as it is, with no newline added.
pub fn raw(text: impl AsRef<str>) {
    write_out(text.as_ref());
}

/// Several lines on stdout.
pub fn lines<I, S>(items: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut s = String::new();
    for l in items {
        s.push_str(l.as_ref());
        s.push('\n');
    }
    write_out(&s);
}

/// One line on stderr, as it is.
pub fn err_line(text: impl AsRef<str>) {
    let mut s = text.as_ref().to_string();
    s.push('\n');
    write_err(&s);
}

/// Text on stderr as it is, with no newline added.
pub fn raw_err(text: impl AsRef<str>) {
    write_err(text.as_ref());
}

/// Bytes from a tool, as they arrive (an installer's output), on stdout or
/// stderr.
pub fn bytes(data: &[u8], to_stderr: bool) {
    if to_stderr {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(data);
        let _ = err.flush();
    } else {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(data);
        let _ = out.flush();
    }
}

/// A progress line on stderr: "fast-ios:" dimmed, inline code accented.
pub fn progress(text: &str) {
    let s = style::err();
    err_line(format!("{} {}", s.dim("fast-ios:"), s.code(text)));
}

/// An error on stderr in the CLI's form: `fast-ios: <message>`.
pub fn error(message: &str) {
    err_line(style::styled_error(message, style::err()));
}

/// A JSON document on stdout in Swift's pretty layout, then a newline.
pub fn json(value: &Value) {
    match fios_core::json::to_string_pretty(value) {
        Ok(text) => line(text),
        Err(e) => error(&e.to_string()),
    }
}

/// One JSON document on one line (streams: `watch`, `heal`, `events`).
pub fn json_line(value: &Value) {
    if let Ok(text) = fios_core::json::to_string(value) {
        line(text);
    }
}
