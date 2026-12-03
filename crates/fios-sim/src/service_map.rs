//! Loads the [`ServiceMap`] of a runtime: reads its job plists
//! (`RuntimeRoot/System/Library/Launch{Daemons,Agents}/*.plist`).

pub use fios_core::service_map::ServiceMap;

use std::path::Path;

use fios_core::FiosError;

use crate::simctl;

/// The map for the runtime `runtime_identifier`
/// (`com.apple.CoreSimulator.SimRuntime.iOS-27-0`).
pub async fn load(runtime_identifier: &str) -> Result<ServiceMap, FiosError> {
    let root = simctl::runtime_root(runtime_identifier).await?;
    Ok(load_root(Path::new(&root)))
}

/// The map from a runtime root folder. Unreadable plists are skipped.
pub fn load_root(root: &Path) -> ServiceMap {
    let mut map = ServiceMap::default();
    for dir in ["System/Library/LaunchDaemons", "System/Library/LaunchAgents"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else { continue };
        let mut files: Vec<_> =
            entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "plist")).collect();
        files.sort();
        for file in files {
            if let Ok(value) = plist::Value::from_file(&file) {
                map.add_job(&file.display().to_string(), &value);
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::{Dictionary, Value};

    #[test]
    fn reads_job_plists() {
        let tmp = tempfile::tempdir().unwrap();
        let daemons = tmp.path().join("System/Library/LaunchDaemons");
        std::fs::create_dir_all(&daemons).unwrap();
        let mut mach = Dictionary::new();
        mach.insert("com.apple.photos.service".into(), Value::Boolean(true));
        let mut job = Dictionary::new();
        job.insert("Label".into(), Value::String("com.apple.assetsd".into()));
        job.insert("MachServices".into(), Value::Dictionary(mach));
        Value::Dictionary(job).to_file_xml(daemons.join("com.apple.assetsd.plist")).unwrap();
        std::fs::write(daemons.join("broken.plist"), "nope").unwrap();
        let map = load_root(tmp.path());
        assert_eq!(map.label("com.apple.photos.service"), Some("com.apple.assetsd"));
        assert_eq!(map.label("com.apple.assetsd"), Some("com.apple.assetsd"));
        assert_eq!(map.plist_for_label.len(), 1);
    }
}
