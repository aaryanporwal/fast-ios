//! Labels fast-ios never disables, whatever a profile or `--disable` asks.
//! Disabling these deadlocks boot, hangs app launch, or breaks basic system
//! UI. The data is `data/never-disable.toml`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

const NEVER_DISABLE_TOML: &str = include_str!("../../../data/never-disable.toml");

#[derive(Deserialize)]
struct File {
    labels: BTreeMap<String, String>,
}

/// Label -> why it stays on, sorted by label.
pub fn labels() -> &'static BTreeMap<String, String> {
    static LABELS: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    LABELS.get_or_init(|| toml::from_str::<File>(NEVER_DISABLE_TOML).expect("data/never-disable.toml is valid").labels)
}

pub fn is_protected(label: &str) -> bool {
    labels().contains_key(label)
}

/// Why `label` is protected, if it is.
pub fn reason(label: &str) -> Option<&'static str> {
    labels().get(label).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;

    #[test]
    fn list_is_complete() {
        assert_eq!(labels().len(), 22);
        assert!(is_protected("com.apple.SpringBoard"));
        assert!(reason("com.apple.gamed").unwrap().ends_with("(simslim)"));
    }

    /// No protected label is slimmable, even if a catalog category lists it.
    #[test]
    fn no_protected_label_is_slimmable() {
        for label in labels().keys() {
            assert!(!catalog::is_slimmable(label));
            // Managed (so a stale override can be lifted), but never disabled.
            assert!(catalog::is_managed(label));
        }
    }
}
