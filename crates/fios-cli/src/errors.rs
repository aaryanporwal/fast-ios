//! Turning a failure into output and an exit code, the way the Swift CLI did.
//!
//! Exit codes: 0 ok, 1 failed, 2 no simulator started (memory short or
//! queue), 64 bad arguments (EX_USAGE). `FiosError::exit_code` holds the rule.

use fios_core::FiosError;

use crate::context::Ctx;
use crate::{output, spec};

/// Exit codes, the same for every command.
pub mod exit {
    pub const OK: i32 = 0;
    /// The command ran and failed (a simulator, app or tool error).
    pub const FAILURE: i32 = 1;
    /// No simulator was started: memory is short, or others' starts ran past the wait.
    pub const REFUSED: i32 = 2;
    /// Bad arguments: unknown option, missing value or argument (EX_USAGE).
    pub const USAGE: i32 = 64;
    /// Stopped with Ctrl-C (128 + SIGINT), as a shell reports it.
    pub const INTERRUPTED: i32 = 130;
}

/// A usage error in the Swift `fail("…")` form: a full stop when the message
/// has none, then where to read more (the command's help when the first
/// word on the command line names a command).
pub fn usage(ctx: &Ctx, message: &str) -> FiosError {
    let command = ctx.argv.iter().find(|w| !w.starts_with('-')).map(String::as_str).unwrap_or("");
    let hint = if spec::find(command).is_some() {
        format!(" See `fast-ios {command} --help`.")
    } else {
        " See `fast-ios help`.".to_string()
    };
    let stop = match message.chars().last() {
        Some('.' | '?' | '!') => "",
        _ => ".",
    };
    FiosError::usage(format!("{message}{stop}{hint}"))
}

/// Prints `error` (JSON on stdout with `--json`, else one styled line on
/// stderr) and returns its exit code.
pub fn report(ctx: &Ctx, error: &FiosError) -> i32 {
    if ctx.json {
        output::json(&error.to_json());
        return error.exit_code();
    }
    let message = match error {
        FiosError::CommandFailed { command, stderr, .. } if !ctx.verbose => plain_tool_error(command, stderr),
        other => other.to_string(),
    };
    output::error(&message);
    error.exit_code()
}

/// A failed `xcrun simctl …` in plain words: which step, Apple's own reason
/// without its error domain and code, and the next step. --verbose keeps all.
pub fn plain_tool_error(command: &str, stderr: &str) -> String {
    let words: Vec<&str> = command.split(' ').filter(|w| !w.is_empty()).collect();
    let step = match words.iter().position(|w| *w == "simctl") {
        Some(i) => {
            // Skip `--set <path>` to find the verb.
            let mut j = i + 1;
            if words.get(j) == Some(&"--set") {
                j += 2;
            }
            match words.get(j) {
                Some(verb) => format!("`simctl {verb}`"),
                None => "`simctl`".to_string(),
            }
        }
        None => {
            let first = words.first().copied().unwrap_or("");
            let name = first.rsplit('/').next().unwrap_or(first);
            format!("`{name}`")
        }
    };
    let reason =
        stderr.split('\n').map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("Underlying error")).unwrap_or("");
    let reason = strip_domains(reason);
    let because = if reason.is_empty() { String::new() } else { format!(": {reason}") };
    format!(
        "Xcode's simulator tool could not finish {step}{because}\nNext: check the simulator and app you named (`fast-ios status`), then run `fast-ios doctor`. Add --verbose to see the full command."
    )
}

/// Removes every `(domain=…)` with the spaces before it.
fn strip_domains(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("(domain=") {
        match rest[start..].find(')') {
            Some(end) => {
                out.push_str(rest[..start].trim_end());
                rest = &rest[start + end + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(argv: &[&str]) -> Ctx {
        Ctx::new(argv.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn usage_hint_names_the_command() {
        let e = usage(&ctx(&["slim"]), "slim needs a simulator");
        assert_eq!(e.to_string(), "slim needs a simulator. See `fast-ios slim --help`.");
        let e = usage(&ctx(&["frob"]), "unknown command frob. Did you mean x?");
        assert_eq!(e.to_string(), "unknown command frob. Did you mean x? See `fast-ios help`.");
        assert_eq!(e.exit_code(), 64);
    }

    #[test]
    fn tool_errors_in_plain_words() {
        let text = plain_tool_error(
            "xcrun simctl --set /tmp/x boot ABC",
            "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=405):\nUnable to boot device in current state: Booted (domain=x, code=1)\nUnderlying error: y\n",
        );
        assert!(text.starts_with(
            "Xcode's simulator tool could not finish `simctl boot`: Unable to boot device in current state: Booted\nNext:"
        ));
        assert!(
            plain_tool_error("/usr/bin/xcodebuild -x", "")
                .starts_with("Xcode's simulator tool could not finish `xcodebuild`\n")
        );
    }
}
