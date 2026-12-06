//! The auto-profile mapping table: when a trigger is present in a built app,
//! keep these services running. The data is `data/capabilities.toml`.
//!
//! Every label not kept by a matching rule is disabled (if it is in
//! [`crate::catalog::slimmable`]). When in doubt a rule keeps more, not less:
//! a kept service costs memory, a missing one breaks a feature.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

use serde::Deserialize;

const CAPABILITIES_TOML: &str = include_str!("../../../data/capabilities.toml");

/// What in a built app makes a rule match.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Trigger {
    /// A top-level Info.plist key, such as a privacy usage description.
    InfoPlistKey(String),
    /// A `UIBackgroundModes` value.
    BackgroundMode(String),
    /// A top-level entitlement key, from the code signature or, for
    /// simulator builds, the binary's `__TEXT,__entitlements` section.
    Entitlement(String),
    /// A system framework any Mach-O in the bundle links.
    Framework(String),
    /// An embedded app extension (`PlugIns/*.appex`) with this
    /// `NSExtensionPointIdentifier`.
    AppExtension(String),
}

impl fmt::Display for Trigger {
    /// The text `matchedRules[].trigger` and the keep reasons show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InfoPlistKey(k) => write!(f, "Info.plist {k}"),
            Self::BackgroundMode(m) => write!(f, "UIBackgroundModes {m}"),
            Self::Entitlement(e) => write!(f, "entitlement {e}"),
            Self::Framework(fw) => write!(f, "links {fw}.framework"),
            Self::AppExtension(p) => write!(f, "embeds a {p} app extension"),
        }
    }
}

/// One row of the auto-profile table: when `trigger` is present in the app,
/// keep `keep` running, for `reason`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CapabilityRule {
    pub trigger: Trigger,
    pub keep: Vec<String>,
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    info_plist_key: Option<String>,
    background_mode: Option<String>,
    entitlement: Option<String>,
    framework: Option<String>,
    app_extension: Option<String>,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    keep: Vec<String>,
    reason: String,
}

#[derive(Deserialize)]
struct File {
    groups: BTreeMap<String, Vec<String>>,
    rules: Vec<RawRule>,
}

fn parse(text: &str) -> Result<Vec<CapabilityRule>, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    file.rules
        .into_iter()
        .map(|r| {
            let triggers: Vec<Trigger> = [
                r.info_plist_key.map(Trigger::InfoPlistKey),
                r.background_mode.map(Trigger::BackgroundMode),
                r.entitlement.map(Trigger::Entitlement),
                r.framework.map(Trigger::Framework),
                r.app_extension.map(Trigger::AppExtension),
            ]
            .into_iter()
            .flatten()
            .collect();
            let [trigger] = <[Trigger; 1]>::try_from(triggers)
                .map_err(|t| format!("rule \"{}\" needs exactly one trigger, has {}", r.reason, t.len()))?;
            let mut keep = Vec::new();
            for g in &r.groups {
                let labels = file.groups.get(g).ok_or_else(|| format!("unknown group {g}"))?;
                keep.extend(labels.iter().cloned());
            }
            keep.extend(r.keep);
            Ok(CapabilityRule { trigger, keep, reason: r.reason })
        })
        .collect()
}

/// Every rule, in table order.
pub fn rules() -> &'static [CapabilityRule] {
    static RULES: OnceLock<Vec<CapabilityRule>> = OnceLock::new();
    RULES.get_or_init(|| parse(CAPABILITIES_TOML).expect("data/capabilities.toml is valid"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;

    #[test]
    fn table_loads_in_order() {
        let r = rules();
        assert_eq!(r.len(), 59);
        assert_eq!(r[0].trigger, Trigger::InfoPlistKey("NSPhotoLibraryUsageDescription".into()));
        assert_eq!(r[0].keep, ["com.apple.assetsd", "com.apple.assetsd.nebulad"]);
        let kv = r
            .iter()
            .find(|r| r.trigger == Trigger::Entitlement("com.apple.developer.ubiquity-kvstore-identifier".into()))
            .unwrap();
        assert_eq!(kv.keep.last().unwrap(), "com.apple.syncdefaultsd");
        assert_eq!(kv.keep.len(), 6);
    }

    /// Every label a capability rule keeps is in the catalog.
    #[test]
    fn rules_name_real_labels() {
        for rule in rules() {
            for label in &rule.keep {
                assert!(catalog::is_slimmable(label), "{} keeps {label}, which is not slimmable", rule.trigger);
            }
            assert!(!rule.reason.is_empty());
        }
    }

    #[test]
    fn trigger_descriptions() {
        assert_eq!(Trigger::Framework("Photos".into()).to_string(), "links Photos.framework");
        assert_eq!(
            Trigger::AppExtension("com.apple.widgetkit-extension".into()).to_string(),
            "embeds a com.apple.widgetkit-extension app extension"
        );
        assert_eq!(Trigger::BackgroundMode("x".into()).to_string(), "UIBackgroundModes x");
    }

    #[test]
    fn a_rule_needs_one_trigger() {
        let bad = "[groups]\n[[rules]]\nreason = \"r\"\n";
        assert!(parse(bad).unwrap_err().contains("exactly one trigger"));
    }
}
