//! What the page shows for one app: the profile `fast-ios profile` derives,
//! grouped by the catalog's categories, with a reason for each kept service.

use std::collections::{BTreeMap, BTreeSet};

use fios_core::catalog;
use fios_core::profile::{self, AppFacts};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub app: String,
    pub off: usize,
    pub total: usize,
    pub categories: Vec<Category>,
}

/// One feature of the simulator. A service in several categories is listed
/// in the first, so the counts add up.
#[derive(Debug, Serialize)]
pub struct Category {
    pub name: &'static str,
    pub description: &'static str,
    pub on: Vec<Service>,
    pub off: Vec<Service>,
}

#[derive(Debug, Serialize)]
pub struct Service {
    pub label: &'static str,
    pub description: &'static str,
    /// What in the app keeps it on, such as "links Photos.framework".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub because: Vec<String>,
}

pub fn report(facts: &AppFacts) -> Report {
    let (profile, rules) = profile::derive(facts, &[], false, &BTreeMap::new());
    let mut seen = BTreeSet::new();
    let categories = catalog::categories()
        .iter()
        .filter_map(|c| {
            let mut out = Category { name: &c.name, description: &c.description, on: Vec::new(), off: Vec::new() };
            for label in c.labels.iter().filter(|l| catalog::is_slimmable(l)) {
                if !seen.insert(label) {
                    continue;
                }
                let because = rules.iter().filter(|r| r.keep.contains(label)).map(|r| r.trigger.to_string()).collect();
                let service = Service { label, description: catalog::description(label), because };
                if profile.keep.contains_key(label) { out.on.push(service) } else { out.off.push(service) }
            }
            (!out.on.is_empty() || !out.off.is_empty()).then_some(out)
        })
        .collect();
    Report { app: facts.app_name(), off: profile.disable.len(), total: catalog::slimmable().len(), categories }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_add_up_and_kept_services_say_why() {
        let facts = AppFacts {
            app_path: "Sample.app".into(),
            info_plist_keys: ["NSPhotoLibraryUsageDescription".to_string()].into(),
            ..AppFacts::default()
        };
        let r = report(&facts);
        let on: Vec<&Service> = r.categories.iter().flat_map(|c| &c.on).collect();
        let off: usize = r.categories.iter().map(|c| c.off.len()).sum();
        assert_eq!((off, off + on.len()), (r.off, r.total));
        assert!(on.iter().any(|s| s.label == "com.apple.assetsd"));
        assert!(on.iter().all(|s| s.because == ["Info.plist NSPhotoLibraryUsageDescription"]));
    }
}
