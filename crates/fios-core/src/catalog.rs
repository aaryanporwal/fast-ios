//! The service catalog: every launchd label fast-ios may disable, grouped by
//! feature. The data is `data/catalog.toml` (from simslim, MIT), embedded at
//! build time and parsed once.
//!
//! Category order and label order inside a category are the file's order,
//! which is what `fast-ios catalog` prints.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::never_disable;

const CATALOG_TOML: &str = include_str!("../../../data/catalog.toml");

/// A group of launchd labels that serve one feature.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
pub struct ServiceCategory {
    pub id: String,
    pub name: String,
    pub description: String,
    /// What stops working while this category is off.
    pub downside: String,
    /// simslim's rounded median phys_footprint increase when only this
    /// category is kept on (iOS 26.5). Not additive.
    pub approx_memory_mb: i64,
    pub labels: Vec<String>,
    /// Shown for transparency; never disabled.
    #[serde(default)]
    pub always_enabled: Vec<AlwaysEnabledService>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
pub struct AlwaysEnabledService {
    pub label: String,
    pub reason: String,
}

#[derive(Deserialize)]
struct CatalogFile {
    categories: Vec<ServiceCategory>,
    #[serde(default)]
    descriptions: BTreeMap<String, String>,
}

struct Catalog {
    categories: Vec<ServiceCategory>,
    descriptions: BTreeMap<String, String>,
    slimmable: BTreeSet<String>,
    managed: BTreeSet<String>,
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let file: CatalogFile = toml::from_str(CATALOG_TOML).expect("data/catalog.toml is valid");
        let protected = never_disable::labels();
        // Protected labels are removed even if a catalog edit lists them by mistake.
        let slimmable: BTreeSet<String> = file
            .categories
            .iter()
            .flat_map(|c| c.labels.iter())
            .filter(|l| !protected.contains_key(*l))
            .cloned()
            .collect();
        let managed = slimmable.iter().cloned().chain(protected.keys().cloned()).collect();
        Catalog { categories: file.categories, descriptions: file.descriptions, slimmable, managed }
    })
}

/// Every category, in display order.
pub fn categories() -> &'static [ServiceCategory] {
    &catalog().categories
}

/// The category with this ID (`widgets`, `siri`, …).
pub fn category(id: &str) -> Option<&'static ServiceCategory> {
    categories().iter().find(|c| c.id == id)
}

/// One-line description per label.
pub fn descriptions() -> &'static BTreeMap<String, String> {
    &catalog().descriptions
}

/// The description of one label, or "" when the catalog has none.
pub fn description(label: &str) -> &'static str {
    descriptions().get(label).map(String::as_str).unwrap_or("")
}

/// Every label a profile may disable: all category labels minus the
/// never-disable list.
pub fn slimmable() -> &'static BTreeSet<String> {
    &catalog().slimmable
}

pub fn is_slimmable(label: &str) -> bool {
    slimmable().contains(label)
}

/// Every label fast-ios writes to: the slimmable set plus the labels it may
/// only re-enable (to repair state left by older tools).
pub fn managed() -> &'static BTreeSet<String> {
    &catalog().managed
}

pub fn is_managed(label: &str) -> bool {
    managed().contains(label)
}

/// The categories that list `label`, in display order.
pub fn categories_containing(label: &str) -> Vec<&'static ServiceCategory> {
    categories().iter().filter(|c| c.labels.iter().any(|l| l == label)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_simslim_order() {
        let ids: Vec<&str> = categories().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.first(), Some(&"widgets"));
        assert_eq!(ids.last(), Some(&"other"));
        assert_eq!(ids.len(), 16);
        let widgets = category("widgets").unwrap();
        assert_eq!(widgets.name, "Widgets & Wallpaper");
        assert_eq!(widgets.approx_memory_mb, 675);
        assert_eq!(widgets.labels[0], "com.apple.PosterBoard");
        assert_eq!(category("siri").unwrap().always_enabled[0].label, "com.apple.assistantd");
    }

    #[test]
    fn every_label_has_a_description() {
        for c in categories() {
            for l in &c.labels {
                assert!(!description(l).is_empty(), "{l} has no description");
            }
        }
    }

    #[test]
    fn categories_containing_a_shared_label() {
        assert!(!categories_containing("com.apple.passd").is_empty());
        assert!(categories_containing("not.a.label").is_empty());
    }
}
