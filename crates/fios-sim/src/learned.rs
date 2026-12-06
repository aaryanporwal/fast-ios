//! What `heal` learned, read-only: `learned.json` in the state folder
//! (bundle id -> label -> service). Profiles keep these services. Writing
//! (learn, forget) belongs to the heal engine.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fios_core::model::LearnedService;

/// Label -> what heal learned, for one app.
pub type Learned = BTreeMap<String, LearnedService>;

/// `<state folder>/learned.json`
pub fn path() -> PathBuf {
    fios_host::paths::state_file("learned.json")
}

/// Everything learned, by bundle id; empty when the file is missing or unreadable.
pub fn all() -> BTreeMap<String, Learned> {
    fios_host::fsx::read_json(&path()).unwrap_or_default()
}

/// What heal learned for one app.
pub fn for_bundle(bundle_id: &str) -> Learned {
    all().remove(bundle_id).unwrap_or_default()
}

/// What heal learned for the app `facts` describe (nothing without a bundle id).
pub fn for_app(facts: &fios_core::profile::AppFacts) -> Learned {
    facts.bundle_identifier.as_deref().map(for_bundle).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_swift_learned_file() {
        let text = r#"{"dev.x":{"com.apple.healthd":{"evidence":"line","label":"com.apple.healthd","learnedAt":"2026-12-01T10:00:00Z","machService":"com.apple.healthd.server","udid":"U"}}}"#;
        let all: BTreeMap<String, Learned> = serde_json::from_str(text).unwrap();
        assert_eq!(all["dev.x"]["com.apple.healthd"].mach_service, "com.apple.healthd.server");
    }
}
