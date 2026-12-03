//! What the menu bar item shows: the memory saved now, the number of light
//! simulators, or the tiger alone. Only the tiger while no light simulator
//! is running.

use serde::{Deserialize, Serialize};

use crate::bytes;
use crate::model::Savings;

/// The Options menu's "Menu Bar Shows" choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelMode {
    /// "1.9 GB": the memory saved.
    #[default]
    Saved,
    /// "2": light simulators running.
    Count,
    /// The tiger only.
    Icon,
}

impl LabelMode {
    /// Every mode, in menu order.
    pub const ALL: [LabelMode; 3] = [LabelMode::Saved, LabelMode::Count, LabelMode::Icon];

    /// The stored value (and the `label-<mode>-…png` file name part).
    pub fn key(self) -> &'static str {
        match self {
            LabelMode::Saved => "saved",
            LabelMode::Count => "count",
            LabelMode::Icon => "icon",
        }
    }

    /// The menu item's title.
    pub fn title(self) -> &'static str {
        match self {
            LabelMode::Saved => "Memory Saved",
            LabelMode::Count => "Light Simulators Running",
            LabelMode::Icon => "Icon Only",
        }
    }
}

/// The label for one mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelContent {
    /// A light simulator runs (the Swift app filled the fallback paw then).
    pub filled: bool,
    /// Text after the tiger.
    pub text: Option<String>,
    /// The tooltip, and what VoiceOver would read.
    pub description: String,
}

/// What the item shows for `mode`, given how many light simulators run and
/// what they save.
pub fn content(running_light: usize, savings: Option<&Savings>, mode: LabelMode) -> LabelContent {
    let text = match mode {
        LabelMode::Saved => savings.filter(|s| s.saved > 0).map(|s| bytes::short(s.saved)),
        LabelMode::Count => (running_light > 0).then(|| running_light.to_string()),
        LabelMode::Icon => None,
    };
    let sims =
        if running_light == 1 { "1 light simulator".to_string() } else { format!("{running_light} light simulators") };
    let description = if running_light == 0 {
        "fast-ios, no light simulators running".to_string()
    } else if let Some(s) = savings {
        format!("fast-ios, about {} saved by {sims}", bytes::short(s.saved))
    } else {
        format!("fast-ios, {sims} running")
    };
    LabelContent { filled: running_light > 0, text, description }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BaselineSource;

    const MB: u64 = 1_048_576;

    fn savings(saved_mb: u64) -> Savings {
        Savings {
            saved: saved_mb * MB,
            current: 0,
            full: 0,
            count: 1,
            settling: false,
            source: BaselineSource::Estimated,
        }
    }

    #[test]
    fn saved_mode() {
        let c = content(2, Some(&savings(3949)), LabelMode::Saved);
        assert_eq!(c.text.as_deref(), Some("3.9 GB"));
        assert!(c.filled);
        assert_eq!(c.description, "fast-ios, about 3.9 GB saved by 2 light simulators");
        // Nothing saved yet: the tiger alone.
        assert_eq!(content(1, Some(&savings(0)), LabelMode::Saved).text, None);
        assert_eq!(content(1, None, LabelMode::Saved).text, None);
    }

    #[test]
    fn count_mode() {
        assert_eq!(content(3, None, LabelMode::Count).text.as_deref(), Some("3"));
        assert_eq!(content(0, None, LabelMode::Count).text, None);
        assert_eq!(content(1, None, LabelMode::Count).description, "fast-ios, 1 light simulator running");
    }

    #[test]
    fn icon_mode_and_idle() {
        assert_eq!(content(3, Some(&savings(100)), LabelMode::Icon).text, None);
        let idle = content(0, None, LabelMode::Saved);
        assert!(!idle.filled);
        assert_eq!(idle.description, "fast-ios, no light simulators running");
    }

    #[test]
    fn mode_keys() {
        for m in LabelMode::ALL {
            let json = serde_json::to_string(&m).unwrap();
            assert_eq!(json, format!("\"{}\"", m.key()));
        }
        assert_eq!(LabelMode::default(), LabelMode::Saved);
    }
}
