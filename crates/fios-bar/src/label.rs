//! What the menu bar item shows: the memory saved now, the memory the
//! simulators use now, the number of light simulators, or the tiger alone. Only the tiger while no light simulator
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
    /// "3.1 GB": what the running simulators use now.
    Using,
    /// "2": light simulators running.
    Count,
    /// The tiger only.
    Icon,
}

impl LabelMode {
    /// Every mode, in menu order.
    pub const ALL: [LabelMode; 4] = [LabelMode::Saved, LabelMode::Using, LabelMode::Count, LabelMode::Icon];

    /// The stored value (and the `label-<mode>-…png` file name part).
    pub fn key(self) -> &'static str {
        match self {
            LabelMode::Saved => "saved",
            LabelMode::Using => "using",
            LabelMode::Count => "count",
            LabelMode::Icon => "icon",
        }
    }

    /// The menu item's title.
    pub fn title(self) -> &'static str {
        match self {
            LabelMode::Saved => "Memory Saved",
            LabelMode::Using => "Memory in Use",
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

/// What the item shows for `mode`, given how many light simulators run,
/// what fast-ios saves, and what every running simulator uses now.
pub fn content(running_light: usize, savings: Option<&Savings>, using: Option<u64>, mode: LabelMode) -> LabelContent {
    let text = match mode {
        LabelMode::Saved => savings.filter(|s| s.saved > 0).map(|s| bytes::short(s.saved)),
        LabelMode::Using => using.filter(|b| *b > 0).map(bytes::short),
        LabelMode::Count => (running_light > 0).then(|| running_light.to_string()),
        LabelMode::Icon => None,
    };
    let sims =
        if running_light == 1 { "1 light simulator".to_string() } else { format!("{running_light} light simulators") };
    let mut description = if let Some(s) = savings.filter(|s| s.saved > 0) {
        if running_light == 0 {
            format!("fast-ios, about {} saved by lanes", bytes::short(s.saved))
        } else {
            format!("fast-ios, about {} saved by {sims}", bytes::short(s.saved))
        }
    } else if running_light == 0 {
        "fast-ios, no light simulators running".to_string()
    } else {
        format!("fast-ios, {sims} running")
    };
    if let Some(b) = using.filter(|b| *b > 0) {
        description += &format!("; simulators use {} now", bytes::short(b));
    }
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
            lanes: Default::default(),
        }
    }

    #[test]
    fn saved_mode() {
        let c = content(2, Some(&savings(3949)), None, LabelMode::Saved);
        assert_eq!(c.text.as_deref(), Some("3.9 GB"));
        assert!(c.filled);
        assert_eq!(c.description, "fast-ios, about 3.9 GB saved by 2 light simulators");
        // Nothing saved yet: the tiger alone.
        assert_eq!(content(1, Some(&savings(0)), None, LabelMode::Saved).text, None);
        assert_eq!(content(1, None, None, LabelMode::Saved).text, None);
    }

    #[test]
    fn using_mode() {
        let c = content(1, Some(&savings(2000)), Some(845 * MB), LabelMode::Using);
        assert_eq!(c.text.as_deref(), Some("845 MB"));
        assert_eq!(c.description, "fast-ios, about 2.0 GB saved by 1 light simulator; simulators use 845 MB now");
        assert_eq!(content(0, None, None, LabelMode::Using).text, None);
        // Lanes alone save memory with no light simulator.
        let lanes = content(0, Some(&savings(5900)), Some(3070 * MB), LabelMode::Saved);
        assert_eq!(lanes.text.as_deref(), Some("5.8 GB"));
        assert!(lanes.description.starts_with("fast-ios, about 5.8 GB saved by lanes"), "{}", lanes.description);
    }

    #[test]
    fn count_mode() {
        assert_eq!(content(3, None, None, LabelMode::Count).text.as_deref(), Some("3"));
        assert_eq!(content(0, None, None, LabelMode::Count).text, None);
        assert_eq!(content(1, None, None, LabelMode::Count).description, "fast-ios, 1 light simulator running");
    }

    #[test]
    fn icon_mode_and_idle() {
        assert_eq!(content(3, Some(&savings(100)), None, LabelMode::Icon).text, None);
        let idle = content(0, None, None, LabelMode::Saved);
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
