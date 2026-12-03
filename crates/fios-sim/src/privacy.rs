//! `--grant`: answers permission prompts before the app starts, with
//! `xcrun simctl privacy <udid> grant <service> <bundle id>`, so an agent's
//! first screenshot is the app and not a system alert. The names and checks
//! are in [`fios_core::privacy`], re-exported here.

pub use fios_core::privacy::*;

use fios_core::FiosError;

use crate::simctl;

/// Grants each service to the app inside the simulator, one simctl call per
/// service ("all" expanded). Do it before launch: iOS terminates a running
/// app for some changes.
pub async fn grant(names: &[String], bundle_id: &str, udid: &str) -> Result<(), FiosError> {
    for name in expand(names) {
        simctl::simctl(["privacy", udid, "grant", name.as_str(), bundle_id]).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::FakeMac;

    #[tokio::test]
    async fn grants_each_service() {
        let fake = FakeMac::new(|_| (0, String::new()));
        fake.run(grant(&["all".into(), "photos".into()], "com.x", "U")).await.unwrap();
        let grants: Vec<String> = fake
            .calls()
            .iter()
            .filter(|c| c.contains(&"privacy".to_string()))
            .map(|c| c[c.len() - 2].clone())
            .collect();
        assert_eq!(grants, ALL_EXPANDED.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    }
}
