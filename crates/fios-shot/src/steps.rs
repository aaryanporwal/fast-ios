//! What `shot` does in the app before the picture: taps, swipes and holds,
//! in the order asked. Each is written as a short text, the same for the
//! CLI flags (`--swipe "up on Photos"`) and the MCP argument
//! (`steps: ["swipe up on Photos"]`):
//!
//! - `tap Continue`
//! - `swipe up`, `swipe left on Photos`, `swipe 200,700 to 200,200`
//! - `hold Brake`, `hold 200,700 for 3`
//!
//! Points are in points of the app's screen, like the frames of the tree.

use fios_core::FiosError;
use serde::{Deserialize, Serialize};

/// How long a hold without `for <seconds>` lasts. iOS counts a long press
/// from half a second.
pub const HOLD_SECONDS: f64 = 1.0;
/// The longest hold.
pub const MAX_HOLD_SECONDS: f64 = 60.0;

/// One step, as the XCTest runner reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Step {
    /// `target` is a label or an identifier.
    Tap { target: String },
    /// Across the whole app, or across the element `target`.
    Swipe {
        direction: Direction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
    /// A swipe between two points.
    Drag { from: [f64; 2], to: [f64; 2] },
    /// A finger down on the element `target`, or on the point `at`.
    Hold {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<[f64; 2]>,
        seconds: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            _ => return None,
        })
    }

    fn word(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// How one step went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    /// The step as text, such as "swipe up".
    pub step: String,
    pub done: bool,
    /// "app", or "system" for a button of a system alert. None when not done.
    #[serde(default)]
    pub place: Option<String>,
    /// Why it was not done, or why a hold has no picture.
    #[serde(default)]
    pub note: Option<String>,
    /// A hold's picture, taken while the finger was down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
}

impl Step {
    /// `swipe up on Photos` and the other forms above.
    pub fn parse(text: &str) -> Result<Self, FiosError> {
        let text = text.trim();
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        match word {
            "tap" => Self::tap(rest),
            "swipe" => Self::swipe(rest),
            "hold" => Self::hold(rest),
            _ => Err(FiosError::invalid(format!(
                "\"{text}\" is not a step. Steps start with tap, swipe or hold, such as \"swipe up\"."
            ))),
        }
    }

    pub fn tap(target: &str) -> Result<Self, FiosError> {
        if target.trim().is_empty() {
            return Err(FiosError::invalid("tap needs the label or identifier of an element."));
        }
        Ok(Self::Tap { target: target.to_string() })
    }

    fn swipe(rest: &str) -> Result<Self, FiosError> {
        if let Some((from, to)) = rest.split_once(" to ")
            && let (Some(from), Some(to)) = (point(from), point(to))
        {
            return Ok(Self::Drag { from, to });
        }
        let (word, target) = match rest.split_once(" on ") {
            Some((word, target)) => (word.trim(), Some(target.trim())),
            None => (rest, None),
        };
        match (Direction::parse(word), target) {
            (Some(direction), None) => Ok(Self::Swipe { direction, target: None }),
            (Some(direction), Some(t)) if !t.is_empty() => Ok(Self::Swipe { direction, target: Some(t.to_string()) }),
            _ => Err(FiosError::invalid(format!(
                "swipe needs up, down, left or right (\"up\", \"left on Photos\"), or two points (\"200,700 to 200,200\"); got \"{rest}\"."
            ))),
        }
    }

    fn hold(rest: &str) -> Result<Self, FiosError> {
        // The last " for <number>" is the time; any other "for" belongs to the label.
        let (what, seconds) = match rest.rsplit_once(" for ").map(|(w, s)| (w, s.trim().parse::<f64>())) {
            Some((what, Ok(seconds))) => (what.trim(), seconds),
            _ => (rest, HOLD_SECONDS),
        };
        if !(seconds > 0.0 && seconds <= MAX_HOLD_SECONDS) {
            return Err(FiosError::invalid(format!(
                "hold takes more than 0 and at most {MAX_HOLD_SECONDS} seconds; got \"{rest}\"."
            )));
        }
        if what.is_empty() {
            return Err(FiosError::invalid(
                "hold needs a label, an identifier or a point, such as \"Brake\" or \"200,700 for 3\".",
            ));
        }
        Ok(match point(what) {
            Some(at) => Self::Hold { target: None, at: Some(at), seconds },
            None => Self::Hold { target: Some(what.to_string()), at: None, seconds },
        })
    }

    /// The step's own running time, on top of finding its element.
    pub fn seconds(&self) -> f64 {
        match self {
            Self::Hold { seconds, .. } => *seconds,
            _ => 0.0,
        }
    }
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tap { target } => write!(f, "tap {target}"),
            Self::Swipe { direction, target: None } => write!(f, "swipe {}", direction.word()),
            Self::Swipe { direction, target: Some(t) } => write!(f, "swipe {} on {t}", direction.word()),
            Self::Drag { from, to } => write!(f, "swipe {},{} to {},{}", from[0], from[1], to[0], to[1]),
            Self::Hold { target, at, seconds } => {
                match (target, at) {
                    (Some(t), _) => write!(f, "hold {t}")?,
                    (None, Some(p)) => write!(f, "hold {},{}", p[0], p[1])?,
                    (None, None) => write!(f, "hold")?,
                }
                write!(f, " for {seconds}")
            }
        }
    }
}

/// `200,700`
fn point(text: &str) -> Option<[f64; 2]> {
    let (x, y) = text.trim().split_once(',')?;
    let number = |s: &str| s.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0);
    Some([number(x)?, number(y)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_read_and_print_the_same() {
        for (text, printed) in [
            ("tap Continue", "tap Continue"),
            ("swipe up", "swipe up"),
            (" swipe  left on Photos on Mars ", "swipe left on Photos on Mars"),
            ("swipe 200,700 to 200, 200.5", "swipe 200,700 to 200,200.5"),
            ("hold Brake", "hold Brake for 1"),
            ("hold 200,700 for 3", "hold 200,700 for 3"),
            ("hold Wait for me", "hold Wait for me for 1"),
            ("hold Wait for me for 0.5", "hold Wait for me for 0.5"),
        ] {
            let step = Step::parse(text).unwrap();
            assert_eq!(step.to_string(), printed);
            assert_eq!(Step::parse(printed).unwrap(), step);
        }
    }

    #[test]
    fn wrong_steps_say_what_is_needed() {
        for (text, part) in [
            ("tap ", "tap needs the label"),
            ("pinch 2", "Steps start with tap, swipe or hold"),
            ("swipe", "swipe needs up, down"),
            ("swipe sideways", "swipe needs up, down"),
            ("swipe up on ", "swipe needs up, down"),
            ("swipe 1,2 to -3,4", "swipe needs up, down"),
            ("hold", "hold needs a label"),
            ("hold A for 0", "at most 60 seconds"),
            ("hold A for 61", "at most 60 seconds"),
            ("hold A for nan", "at most 60 seconds"),
        ] {
            let e = Step::parse(text).unwrap_err();
            assert_eq!(e.code(), "invalid_arguments", "{text}");
            assert!(e.to_string().contains(part), "{text}: {e}");
        }
    }

    #[test]
    fn the_runner_gets_a_kind_and_only_what_was_given() {
        let json = |t: &str| serde_json::to_value(Step::parse(t).unwrap()).unwrap();
        assert_eq!(json("tap Go"), serde_json::json!({"kind": "tap", "target": "Go"}));
        assert_eq!(json("swipe up"), serde_json::json!({"kind": "swipe", "direction": "up"}));
        assert_eq!(json("swipe 1,2 to 3,4"), serde_json::json!({"kind": "drag", "from": [1.0, 2.0], "to": [3.0, 4.0]}));
        assert_eq!(json("hold 5,6 for 2"), serde_json::json!({"kind": "hold", "at": [5.0, 6.0], "seconds": 2.0}));
    }
}
