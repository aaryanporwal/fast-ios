//! Colour: whether a stream gets it, and the CLI's only styling layer.
//!
//! Call sites say what a word means (`style::out().good("light")`), never
//! which escape code it gets. Every coloured word keeps its meaning without
//! colour: "light", "full", "ok", "problem". The escape codes are the Swift
//! fast-ios's, byte for byte.

use std::io::IsTerminal;
use std::sync::OnceLock;

/// Whether and how a stream gets colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// No escape codes at all.
    None,
    /// The 8 basic ANSI colours.
    Basic,
    /// The 256-colour palette.
    Palette256,
}

/// What each style means. Colours are mid-tone so they read on dark and
/// light backgrounds: no bright white, no black.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The tiger's orange: the one number or name that matters.
    Accent,
    /// Light, on, ok.
    Good,
    /// Full, warnings.
    Caution,
    /// Errors, problems.
    Bad,
    /// Secondary text, paths, hints.
    Dim,
    Bold,
}

impl Role {
    pub const ALL: [Role; 6] = [Role::Accent, Role::Good, Role::Caution, Role::Bad, Role::Dim, Role::Bold];
}

/// The rules, in order:
/// 1. `--json` and `--no-color` never colour.
/// 2. `NO_COLOR` (any value, even empty), `CLICOLOR=0` and `TERM=dumb` turn it off.
/// 3. `FORCE_COLOR` (any value except "0") or `CLICOLOR_FORCE=1` turn it on, even when piped.
/// 4. Otherwise colour only when the stream is a terminal.
///
/// The depth is 256 colours when TERM or COLORTERM says so, else basic.
pub fn depth(is_terminal: bool, env: &dyn Fn(&str) -> Option<String>, json: bool, no_color_flag: bool) -> Depth {
    if json || no_color_flag {
        return Depth::None;
    }
    if env("NO_COLOR").is_some() {
        return Depth::None;
    }
    if env("CLICOLOR").as_deref() == Some("0") {
        return Depth::None;
    }
    if env("TERM").as_deref() == Some("dumb") {
        return Depth::None;
    }
    let force = env("FORCE_COLOR");
    let forced = force.as_deref().is_some_and(|v| v != "0") || env("CLICOLOR_FORCE").as_deref() == Some("1");
    if !forced && !is_terminal {
        return Depth::None;
    }
    let term = env("TERM").unwrap_or_default();
    let colorterm = env("COLORTERM").unwrap_or_default();
    if term.contains("256")
        || colorterm == "truecolor"
        || colorterm == "24bit"
        || force.as_deref() == Some("2")
        || force.as_deref() == Some("3")
    {
        return Depth::Palette256;
    }
    Depth::Basic
}

/// The SGR parameters for a role at a depth ("" at [`Depth::None`]).
pub fn sgr(role: Role, depth: Depth) -> &'static str {
    match (depth, role) {
        (Depth::None, _) => "",
        (_, Role::Bold) => "1",
        (_, Role::Dim) => "2",
        // 166 (dark orange) and friends hold contrast on white and on near-black.
        (Depth::Palette256, Role::Accent) => "38;5;166",
        (Depth::Palette256, Role::Good) => "38;5;34",
        (Depth::Palette256, Role::Caution) => "38;5;136",
        (Depth::Palette256, Role::Bad) => "38;5;160",
        (Depth::Basic, Role::Accent) => "33",
        (Depth::Basic, Role::Good) => "32",
        (Depth::Basic, Role::Caution) => "33",
        (Depth::Basic, Role::Bad) => "31",
    }
}

/// `text` wrapped in one escape sequence for `roles`, or unchanged.
pub fn paint(text: &str, roles: &[Role], depth: Depth) -> String {
    let codes: Vec<&str> = roles.iter().map(|r| sgr(*r, depth)).filter(|c| !c.is_empty()).collect();
    if codes.is_empty() || text.is_empty() {
        return text.to_string();
    }
    format!("\u{1b}[{}m{}\u{1b}[0m", codes.join(";"), text)
}

/// Styles for one stream at one depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Styler {
    pub depth: Depth,
}

impl Styler {
    pub const PLAIN: Styler = Styler { depth: Depth::None };

    pub fn new(depth: Depth) -> Self {
        Self { depth }
    }
    pub fn is_plain(&self) -> bool {
        self.depth == Depth::None
    }
    pub fn accent(&self, s: &str) -> String {
        paint(s, &[Role::Accent, Role::Bold], self.depth)
    }
    pub fn good(&self, s: &str) -> String {
        paint(s, &[Role::Good], self.depth)
    }
    pub fn caution(&self, s: &str) -> String {
        paint(s, &[Role::Caution], self.depth)
    }
    pub fn bad(&self, s: &str) -> String {
        paint(s, &[Role::Bad, Role::Bold], self.depth)
    }
    pub fn dim(&self, s: &str) -> String {
        paint(s, &[Role::Dim], self.depth)
    }
    pub fn bold(&self, s: &str) -> String {
        paint(s, &[Role::Bold], self.depth)
    }

    /// Inline `code` spans in a sentence, such as "run `fast-ios on`", get the
    /// accent colour (and lose their backticks). Plain output keeps the backticks.
    pub fn code(&self, sentence: &str) -> String {
        if self.is_plain() {
            return sentence.to_string();
        }
        let parts: Vec<&str> = sentence.split('`').collect();
        if parts.len() < 3 {
            return sentence.to_string();
        }
        parts
            .iter()
            .enumerate()
            .map(|(i, p)| if i % 2 == 1 { paint(p, &[Role::Accent], self.depth) } else { (*p).to_string() })
            .collect()
    }

    /// "light" in green, "full" in yellow: the word stays.
    pub fn state(&self, light: bool) -> String {
        if light { self.good("light") } else { self.caution("full") }
    }

    /// A short bar: light memory against a full simulator's, in cells. Plain
    /// characters so it reads in monochrome too. Green for a light
    /// simulator, yellow for a full one, like its word.
    pub fn bar(&self, used: i64, full: i64, width: i64, light: bool) -> String {
        if full <= 0 || width <= 0 {
            return String::new();
        }
        let ratio = (used as f64 / full as f64 * width as f64).round() as i64;
        let filled = ratio.clamp(1, width).max(1);
        let cells = "█".repeat(filled as usize);
        let rest = "░".repeat((width - filled) as usize);
        let painted = if light { self.good(&cells) } else { self.caution(&cells) };
        painted + &self.dim(&rest)
    }
}

struct Streams {
    out: Styler,
    err: Styler,
    width: Option<usize>,
}

static STREAMS: OnceLock<Streams> = OnceLock::new();

/// Decides colour for stdout and stderr once, from the whole command line
/// (`--json` and `--no-color` anywhere, as the Swift version read them) and
/// the environment. Later calls do nothing.
pub fn init(args: &[String]) {
    STREAMS.get_or_init(|| {
        let json = args.iter().any(|a| a == "--json");
        let no_color = args.iter().any(|a| a == "--no-color");
        let env = |k: &str| std::env::var(k).ok();
        let stdout_tty = std::io::stdout().is_terminal();
        let stderr_tty = std::io::stderr().is_terminal();
        let width = if stdout_tty {
            terminal_size::terminal_size_of(std::io::stdout()).map(|(w, _)| w.0 as usize).filter(|w| *w > 0)
        } else {
            None
        };
        Streams {
            out: Styler::new(depth(stdout_tty, &env, json, no_color)),
            // stderr decides for itself: `fast-ios run > log` still colours its progress on the terminal.
            err: Styler::new(depth(stderr_tty, &env, json, no_color)),
            width,
        }
    });
}

/// Styles for stdout (plain until [`init`] runs).
pub fn out() -> Styler {
    STREAMS.get().map(|s| s.out).unwrap_or(Styler::PLAIN)
}

/// Styles for stderr (plain until [`init`] runs).
pub fn err() -> Styler {
    STREAMS.get().map(|s| s.err).unwrap_or(Styler::PLAIN)
}

/// Columns of the terminal stdout is on; None when stdout is not a terminal.
pub fn terminal_width() -> Option<usize> {
    STREAMS.get().and_then(|s| s.width)
}

/// An error on stderr: the first word red, the rest plain, so the next step is easy to read.
pub fn styled_error(message: &str, s: Styler) -> String {
    if s.is_plain() {
        return format!("fast-ios: {message}");
    }
    format!("{} {}", s.bad("fast-ios:"), s.code(message))
}

/// Pads with spaces on the right to `width` characters, or cuts to it, like
/// Swift's `padding(toLength:withPad:startingAt:)`.
pub fn pad(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n >= width { s.chars().take(width).collect() } else { format!("{s}{}", " ".repeat(width - n)) }
}

/// Right-aligns in `n` characters; a longer text gets one leading space.
pub fn left_pad(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count >= n { format!(" {s}") } else { format!("{}{s}", " ".repeat(n - count)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn d(tty: bool, env: &[(&str, &str)], json: bool, flag: bool) -> Depth {
        let map: HashMap<String, String> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        depth(tty, &|k| map.get(k).cloned(), json, flag)
    }

    const TTY: &[(&str, &str)] = &[("TERM", "xterm-256color")];

    #[test]
    fn colour_only_on_a_terminal_never_in_json_or_no_color() {
        assert_eq!(d(true, TTY, false, false), Depth::Palette256);
        assert_eq!(d(false, TTY, false, false), Depth::None);
        assert_eq!(d(true, TTY, true, false), Depth::None);
        assert_eq!(d(true, TTY, false, true), Depth::None);
        assert_eq!(d(true, &[("TERM", "xterm")], false, false), Depth::Basic);
    }

    #[test]
    fn off_switches_win_even_when_forced() {
        for env in [[("NO_COLOR", "")], [("NO_COLOR", "1")], [("CLICOLOR", "0")], [("TERM", "dumb")]] {
            assert_eq!(d(true, &env, false, false), Depth::None, "{env:?}");
            let forced = [env[0], ("FORCE_COLOR", "1")];
            assert_eq!(d(false, &forced, false, false), Depth::None, "{forced:?}");
        }
    }

    #[test]
    fn forcing() {
        assert_eq!(d(false, &[("FORCE_COLOR", "1")], false, false), Depth::Basic);
        assert_eq!(d(false, &[("CLICOLOR_FORCE", "1")], false, false), Depth::Basic);
        assert_eq!(d(false, &[("FORCE_COLOR", "0")], false, false), Depth::None);
        assert_eq!(d(false, &[("FORCE_COLOR", "1")], true, false), Depth::None);
    }

    #[test]
    fn safe_palette() {
        for depth in [Depth::Basic, Depth::Palette256] {
            for role in Role::ALL {
                let code = sgr(role, depth);
                for banned in ["30", "37", "97", "90", "38;5;15", "38;5;16", "38;5;231", "38;5;0", "38;5;7"] {
                    assert_ne!(code, banned, "{role:?} at {depth:?}");
                }
            }
        }
        assert_eq!(paint("light", &[Role::Good], Depth::None), "light");
    }

    #[test]
    fn escape_codes_match_swift() {
        let s = Styler::new(Depth::Palette256);
        assert_eq!(s.accent("x"), "\u{1b}[38;5;166;1mx\u{1b}[0m");
        assert_eq!(s.code("run `fast-ios on` now"), "run \u{1b}[38;5;166mfast-ios on\u{1b}[0m now");
        assert_eq!(Styler::PLAIN.code("run `fast-ios on` now"), "run `fast-ios on` now");
        assert_eq!(s.code("one ` tick"), "one ` tick");
        assert_eq!(styled_error("bad", Styler::PLAIN), "fast-ios: bad");
    }

    #[test]
    fn bar_keeps_one_cell() {
        assert_eq!(Styler::PLAIN.bar(1, 1000, 4, true), "█░░░");
        assert_eq!(Styler::PLAIN.bar(1000, 1000, 4, true), "████");
        assert_eq!(Styler::PLAIN.bar(1, 0, 4, true), "");
    }
}
