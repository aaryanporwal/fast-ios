//! Maps the Mach service names that appear in failure log lines to the
//! launchd labels fast-ios manages, from the runtime's own job plists
//! (`RuntimeRoot/System/Library/Launch{Daemons,Agents}/*.plist`: `Label` and
//! the keys of `MachServices`). Example: com.apple.photos.service ->
//! com.apple.assetsd.
//!
//! This is the pure mapping; `fios_sim::service_map::load` finds the runtime
//! and reads its plists.

use std::collections::BTreeMap;

use plist::Value;

use crate::catalog;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceMap {
    /// Mach service name (or label) -> label.
    pub label_for_mach: BTreeMap<String, String>,
    /// Label -> the job plist's path.
    pub plist_for_label: BTreeMap<String, String>,
}

impl ServiceMap {
    /// Adds one job plist. Only slimmable labels are mapped.
    pub fn add_job(&mut self, path: &str, plist: &Value) {
        let Some(dict) = plist.as_dictionary() else { return };
        let Some(label) = dict.get("Label").and_then(Value::as_string) else { return };
        if !catalog::is_slimmable(label) {
            return;
        }
        self.plist_for_label.insert(label.to_string(), path.to_string());
        // A label is also reachable under its own name.
        self.label_for_mach.entry(label.to_string()).or_insert_with(|| label.to_string());
        if let Some(services) = dict.get("MachServices").and_then(Value::as_dictionary) {
            for name in services.keys() {
                self.label_for_mach.insert(name.clone(), label.to_string());
            }
        }
    }

    /// The map from `(path, parsed plist)` pairs.
    pub fn from_jobs<'a>(jobs: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Self {
        let mut map = Self::default();
        for (path, plist) in jobs {
            map.add_job(path, plist);
        }
        map
    }

    /// The managed label behind a Mach service name.
    pub fn label(&self, mach_service: &str) -> Option<&str> {
        self.label_for_mach.get(mach_service).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::Dictionary;

    fn job(label: &str, services: &[&str]) -> Value {
        let mut d = Dictionary::new();
        d.insert("Label".into(), Value::String(label.into()));
        let mut m = Dictionary::new();
        for s in services {
            m.insert(s.to_string(), Value::Boolean(true));
        }
        d.insert("MachServices".into(), Value::Dictionary(m));
        Value::Dictionary(d)
    }

    #[test]
    fn maps_mach_services_of_slimmable_jobs() {
        let assets = job("com.apple.assetsd", &["com.apple.photos.service"]);
        let board = job("com.apple.backboardd", &["com.apple.backboard.display"]);
        let map = ServiceMap::from_jobs([("/a.plist", &assets), ("/b.plist", &board)]);
        assert_eq!(map.label("com.apple.photos.service"), Some("com.apple.assetsd"));
        assert_eq!(map.label("com.apple.assetsd"), Some("com.apple.assetsd"));
        assert_eq!(map.label("com.apple.backboard.display"), None);
        assert_eq!(map.plist_for_label["com.apple.assetsd"], "/a.plist");
    }
}
