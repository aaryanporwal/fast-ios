//! Profiles: which slimmable services a simulator keeps, and why
//! (Swift's `Profiler`).
//!
//! [`derive`] reads [`AppFacts`] (what a built app declares and links, as
//! fios-inspect reads them) through the capability map; [`full`] keeps
//! nothing but `--keep`; [`build`] turns a keep map into a profile. A
//! profile's `keep` and `disable` always partition the slimmable catalog.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::capability_map::{self, CapabilityRule, Trigger};
use crate::catalog;
use crate::json::date;
use crate::keep_names;
use crate::model::{LearnedService, SlimProfile};

/// What fast-ios reads from a built app to choose its services. Produced by
/// `fios_inspect::inspect`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppFacts {
    pub app_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_identifier: Option<String>,
    pub info_plist_keys: BTreeSet<String>,
    pub background_modes: BTreeSet<String>,
    pub entitlements: BTreeSet<String>,
    pub frameworks: BTreeSet<String>,
    /// NSExtensionPointIdentifier of each embedded app extension.
    pub extension_points: BTreeSet<String>,
}

impl AppFacts {
    /// "MyApp.app": the last path component.
    pub fn app_name(&self) -> String {
        Path::new(&self.app_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.app_path.clone())
    }

    pub fn has(&self, trigger: &Trigger) -> bool {
        match trigger {
            Trigger::InfoPlistKey(k) => self.info_plist_keys.contains(k),
            Trigger::BackgroundMode(m) => self.background_modes.contains(m),
            Trigger::Entitlement(e) => self.entitlements.contains(e),
            Trigger::Framework(f) => self.frameworks.contains(f),
            Trigger::AppExtension(p) => self.extension_points.contains(p),
        }
    }
}

/// Kept label -> the reasons it is kept.
pub type KeepMap = BTreeMap<String, Vec<String>>;

/// Disables every slimmable label but `extra` (`--keep` names). Used when no
/// app is known.
pub fn full(extra: &[String]) -> SlimProfile {
    let mut keep = KeepMap::new();
    add_kept(extra, &mut keep);
    build("full", None, keep)
}

/// Adds `--keep` names (category IDs, category names or labels) as kept
/// labels, with the reason "kept with --keep[ <name>]".
pub fn add_kept(names: &[String], keep: &mut KeepMap) {
    for (label, given) in keep_names::expand(names) {
        let reason = if given == label { "kept with --keep".to_string() } else { format!("kept with --keep {given}") };
        keep.entry(label).or_default().push(reason);
    }
}

/// Derives the profile from what the app declares and links. Returns the
/// profile and the rules that matched, in table order.
///
/// `strict` keeps only what the app declares (Info.plist keys, background
/// modes, entitlements, embedded extensions) and ignores linked frameworks,
/// which libraries pull in whether the app uses them or not. Pair it with
/// `heal`, which turns a needed service back on.
///
/// `learned` (label -> service, from learned.json for this app's bundle id)
/// is always kept.
pub fn derive(
    facts: &AppFacts,
    extra: &[String],
    strict: bool,
    learned: &BTreeMap<String, LearnedService>,
) -> (SlimProfile, Vec<&'static CapabilityRule>) {
    let matches: Vec<&'static CapabilityRule> = capability_map::rules()
        .iter()
        .filter(|rule| !(strict && matches!(rule.trigger, Trigger::Framework(_))) && facts.has(&rule.trigger))
        .collect();
    let mut keep = KeepMap::new();
    for rule in &matches {
        for label in &rule.keep {
            keep.entry(label.clone()).or_default().push(format!("{}: {}", rule.trigger, rule.reason));
        }
    }
    add_kept(extra, &mut keep);
    if facts.bundle_identifier.is_some() {
        for (label, l) in learned {
            keep.entry(label.clone()).or_default().push(format!(
                "learned by heal {}: the app called {}",
                date::format(&l.learned_at),
                l.mach_service
            ));
        }
    }
    let name = format!("{}{}", if strict { "strict: " } else { "auto: " }, facts.app_name());
    (build(&name, Some(facts.app_path.clone()), keep), matches)
}

/// The profile for a keep map: kept labels outside the slimmable catalog are
/// dropped; every other slimmable label is disabled, sorted.
pub fn build(name: &str, app_path: Option<String>, keep: KeepMap) -> SlimProfile {
    let slimmable = catalog::slimmable();
    let kept: KeepMap = keep.into_iter().filter(|(l, _)| slimmable.contains(l)).collect();
    let disable = slimmable.iter().filter(|l| !kept.contains_key(*l)).cloned().collect();
    SlimProfile { name: name.to_string(), app_path, keep: kept, disable }
}

/// The saved profile with `--keep` names added (what `slim` without an app
/// does with the last derived profile).
pub fn with_kept(saved: &SlimProfile, extra: &[String]) -> SlimProfile {
    if extra.is_empty() {
        return saved.clone();
    }
    let mut merged = saved.keep.clone();
    add_kept(extra, &mut merged);
    build(&saved.name, saved.app_path.clone(), merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::never_disable;

    fn facts(keys: &[&str], frameworks: &[&str]) -> AppFacts {
        AppFacts {
            app_path: "/tmp/Lib.app".into(),
            bundle_identifier: Some("dev.fastios.lib".into()),
            info_plist_keys: keys.iter().map(|s| s.to_string()).collect(),
            frameworks: frameworks.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    /// --keep keeps a catalog service, with the reason.
    #[test]
    fn explicit_keep() {
        let p = full(&["com.apple.healthd".into()]);
        assert_eq!(p.keep["com.apple.healthd"], ["kept with --keep"]);
        assert!(!p.disable.contains(&"com.apple.healthd".to_string()));
        let p = full(&["health".into()]);
        assert_eq!(p.keep["com.apple.healthd"], ["kept with --keep health"]);
    }

    /// strict ignores linked frameworks, keeps declared capabilities.
    #[test]
    fn strict_ignores_frameworks() {
        let f = facts(&["NSContactsUsageDescription"], &["StoreKit", "Photos"]);
        let none = BTreeMap::new();
        let loose = derive(&f, &[], false, &none).0;
        let strict = derive(&f, &[], true, &none).0;
        assert!(loose.keep.contains_key("com.apple.storekitd"));
        assert!(loose.keep.contains_key("com.apple.assetsd"));
        assert!(!strict.keep.contains_key("com.apple.storekitd"));
        assert!(!strict.keep.contains_key("com.apple.assetsd"));
        assert!(strict.keep.contains_key("com.apple.contactsd"));
        assert_eq!(strict.name, "strict: Lib.app");
        assert_eq!(loose.name, "auto: Lib.app");
    }

    /// Services heal learned for an app are kept in its next profile.
    #[test]
    fn learned_services_are_kept() {
        let f = facts(&[], &[]);
        let mut learned = BTreeMap::new();
        learned.insert(
            "com.apple.healthd".to_string(),
            LearnedService {
                label: "com.apple.healthd".into(),
                mach_service: "com.apple.healthd.server".into(),
                evidence: "line".into(),
                learned_at: date::parse("2026-12-01T10:00:00Z").unwrap(),
                udid: "X".into(),
            },
        );
        let p = derive(&f, &[], true, &learned).0;
        assert_eq!(
            p.keep["com.apple.healthd"],
            ["learned by heal 2026-12-01T10:00:00Z: the app called com.apple.healthd.server"]
        );
        assert!(!derive(&f, &[], false, &BTreeMap::new()).0.keep.contains_key("com.apple.healthd"));
    }

    /// keep + disable always partition the slimmable catalog.
    #[test]
    fn keep_and_disable_partition_catalog() {
        let f = facts(&["NSPhotoLibraryUsageDescription"], &["PhotosUI"]);
        let (p, _) =
            derive(&f, &["com.apple.Maps.mapspushd".into(), "not.a.catalog.label".into()], false, &BTreeMap::new());
        let kept: BTreeSet<String> = p.keep.keys().cloned().collect();
        let disabled: BTreeSet<String> = p.disable.iter().cloned().collect();
        assert!(kept.is_disjoint(&disabled));
        assert_eq!(&kept.union(&disabled).cloned().collect::<BTreeSet<_>>(), catalog::slimmable());
        assert!(!p.keep.contains_key("not.a.catalog.label"));
        let mut sorted = p.disable.clone();
        sorted.sort();
        assert_eq!(p.disable, sorted);
    }

    /// No profile disables a protected label, whatever is asked.
    #[test]
    fn profiles_never_disable_protected() {
        for p in [full(&[]), build("custom", None, KeepMap::new())] {
            assert!(p.disable.iter().all(|l| !never_disable::is_protected(l)));
        }
    }

    #[test]
    fn with_kept_merges() {
        let saved = full(&[]);
        let merged = with_kept(&saved, &["com.apple.healthd".into()]);
        assert_eq!(merged.name, "full");
        assert!(merged.keep.contains_key("com.apple.healthd"));
        assert_eq!(with_kept(&saved, &[]), saved);
    }
}
