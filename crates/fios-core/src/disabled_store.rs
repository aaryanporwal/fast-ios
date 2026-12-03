//! The pure half of a simulator's launchd overrides file, `disabled.plist`:
//! a flat dictionary of label -> bool that launchd_sim reads when it starts.
//! Reading and writing the file is `fios_sim::disabled_store`.
//!
//! [`merge`] makes the managed labels match a profile. Entries fast-ios does
//! not manage are left exactly as they were, whatever their value.

use std::collections::{BTreeMap, BTreeSet};

use plist::{Dictionary, Value};

use crate::never_disable;

/// What a [`merge`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Change {
    /// Labels newly set to `true`, sorted.
    pub disabled: Vec<String>,
    /// Labels whose `true` entry was removed, sorted.
    pub reenabled: Vec<String>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.disabled.is_empty() && self.reenabled.is_empty()
    }
}

/// The labels of `disable` fast-ios may write: managed and not protected.
pub fn safe_disable(disable: &BTreeSet<String>, managed: &BTreeSet<String>) -> BTreeSet<String> {
    disable.iter().filter(|l| managed.contains(*l) && !never_disable::is_protected(l)).cloned().collect()
}

/// Every boolean entry. Entries of another type are left out (launchd only
/// writes booleans).
pub fn entries(dict: &Dictionary) -> BTreeMap<String, bool> {
    dict.iter().filter_map(|(k, v)| v.as_boolean().map(|b| (k.clone(), b))).collect()
}

/// The labels set to `true`.
pub fn disabled_labels(dict: &Dictionary) -> BTreeSet<String> {
    dict.iter().filter(|(_, v)| v.as_boolean() == Some(true)).map(|(k, _)| k.clone()).collect()
}

/// A dictionary from label -> bool entries.
pub fn dictionary(entries: &BTreeMap<String, bool>) -> Dictionary {
    entries.iter().map(|(k, v)| (k.clone(), Value::Boolean(*v))).collect()
}

/// Makes the managed labels match `disable`: each safe label in `disable`
/// gets `true`; each other managed label that is `true` loses its entry,
/// which returns it to the job's own default. Entries outside `managed` are
/// never touched, and protected labels are never set to `true`.
pub fn merge(dict: &mut Dictionary, disable: &BTreeSet<String>, managed: &BTreeSet<String>) -> Change {
    let safe = safe_disable(disable, managed);
    let mut change = Change::default();
    for label in &safe {
        if dict.get(label).and_then(Value::as_boolean) != Some(true) {
            dict.insert(label.clone(), Value::Boolean(true));
            change.disabled.push(label.clone());
        }
    }
    let lift: Vec<String> = dict
        .iter()
        .filter(|(k, v)| v.as_boolean() == Some(true) && managed.contains(*k) && !safe.contains(*k))
        .map(|(k, _)| k.clone())
        .collect();
    for label in lift {
        dict.remove(&label);
        change.reenabled.push(label);
    }
    change.disabled.sort();
    change.reenabled.sort();
    change
}

/// True when [`merge`] would change something: the reboot decision for a
/// running simulator.
pub fn pending(dict: &Dictionary, disable: &BTreeSet<String>, managed: &BTreeSet<String>) -> bool {
    let mut copy = dict.clone();
    !merge(&mut copy, disable, managed).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;
    use proptest::prelude::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn dict(items: &[(&str, bool)]) -> Dictionary {
        items.iter().map(|(k, v)| (k.to_string(), Value::Boolean(*v))).collect()
    }

    /// apply disables, re-enables, and never touches labels it does not manage.
    #[test]
    fn merge_changes_only_managed_labels() {
        let managed = set(&["com.apple.assetsd", "com.apple.contactsd", "com.apple.healthd"]);
        let mut d = dict(&[("com.apple.healthd", true), ("com.vendor.other", true), ("com.apple.own", false)]);
        let change = merge(&mut d, &set(&["com.apple.assetsd", "com.apple.contactsd", "not.managed"]), &managed);
        assert_eq!(change.disabled, ["com.apple.assetsd", "com.apple.contactsd"]);
        assert_eq!(change.reenabled, ["com.apple.healthd"]);
        assert_eq!(
            entries(&d),
            entries(&dict(&[
                ("com.apple.assetsd", true),
                ("com.apple.contactsd", true),
                ("com.vendor.other", true),
                ("com.apple.own", false)
            ]))
        );
    }

    /// apply refuses to write a protected label, and lifts one an older tool left.
    #[test]
    fn merge_never_disables_protected() {
        let mut d = dict(&[("com.apple.backboardd", true)]);
        let mut want: BTreeSet<String> = never_disable::labels().keys().cloned().collect();
        want.insert("com.apple.assetsd".into());
        let change = merge(&mut d, &want, catalog::managed());
        assert_eq!(change.disabled, ["com.apple.assetsd"]);
        assert_eq!(change.reenabled, ["com.apple.backboardd"]);
    }

    /// slim reboots a booted simulator only when the store would change.
    #[test]
    fn pending_change() {
        let managed = catalog::managed();
        let want = set(&["com.apple.assetsd", "com.apple.contactsd"]);
        let mut d = Dictionary::new();
        assert!(pending(&d, &want, managed), "empty store: change pending");
        merge(&mut d, &want, managed);
        assert!(!pending(&d, &want, managed), "already applied: no reboot");
        assert!(pending(&d, &set(&["com.apple.assetsd"]), managed), "contactsd must be re-enabled");
        let mut with_protected = want.clone();
        with_protected.insert("com.apple.backboardd".into());
        assert!(!pending(&d, &with_protected, managed), "a protected label in the request is dropped, not a change");
    }

    #[test]
    fn non_boolean_entries_survive() {
        let mut d = Dictionary::new();
        d.insert("com.vendor.weird".into(), Value::String("x".into()));
        merge(&mut d, &set(&["com.apple.assetsd"]), catalog::managed());
        assert_eq!(d.get("com.vendor.weird").and_then(Value::as_string), Some("x"));
    }

    fn label() -> impl Strategy<Value = String> {
        let pool: Vec<String> = catalog::managed()
            .iter()
            .take(12)
            .cloned()
            .chain(["com.vendor.a", "com.vendor.b", "com.apple.backboardd", "com.apple.SpringBoard"].map(String::from))
            .collect();
        proptest::sample::select(pool)
    }

    fn arb_dict() -> impl Strategy<Value = Dictionary> {
        proptest::collection::btree_map(label(), any::<bool>(), 0..12).prop_map(|m| dictionary(&m))
    }

    proptest! {
        /// Entries outside `managed` are left as they were.
        #[test]
        fn unmanaged_entries_are_untouched(mut d in arb_dict(), disable in proptest::collection::btree_set(label(), 0..10)) {
            let before = d.clone();
            let managed = catalog::managed();
            merge(&mut d, &disable, managed);
            for (k, v) in before.iter().filter(|(k, _)| !managed.contains(*k)) {
                prop_assert_eq!(d.get(k), Some(v));
            }
            for k in d.keys().filter(|k| !managed.contains(*k)) {
                prop_assert!(before.contains_key(k));
            }
        }

        /// After a merge, the managed labels set to true are exactly the safe request.
        #[test]
        fn managed_true_set_matches_request(mut d in arb_dict(), disable in proptest::collection::btree_set(label(), 0..10)) {
            let managed = catalog::managed();
            merge(&mut d, &disable, managed);
            let on: BTreeSet<String> = disabled_labels(&d).into_iter().filter(|l| managed.contains(l)).collect();
            prop_assert_eq!(on, safe_disable(&disable, managed));
            prop_assert!(disabled_labels(&d).iter().all(|l| !never_disable::is_protected(l) || !managed.contains(l)));
        }

        /// A second merge with the same request changes nothing.
        #[test]
        fn merge_is_idempotent(mut d in arb_dict(), disable in proptest::collection::btree_set(label(), 0..10)) {
            let managed = catalog::managed();
            merge(&mut d, &disable, managed);
            let after = d.clone();
            prop_assert!(merge(&mut d, &disable, managed).is_empty());
            prop_assert_eq!(d, after);
        }

        /// The change lists what moved, and `pending` agrees with it.
        #[test]
        fn change_describes_the_difference(d in arb_dict(), disable in proptest::collection::btree_set(label(), 0..10)) {
            let managed = catalog::managed();
            let was_pending = pending(&d, &disable, managed);
            let before = disabled_labels(&d);
            let mut after = d.clone();
            let change = merge(&mut after, &disable, managed);
            prop_assert_eq!(was_pending, !change.is_empty());
            let now = disabled_labels(&after);
            for l in &change.disabled { prop_assert!(!before.contains(l) && now.contains(l)); }
            for l in &change.reenabled { prop_assert!(before.contains(l) && !now.contains(l)); }
        }
    }
}
