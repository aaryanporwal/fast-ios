//! `--grant`: the permissions `xcrun simctl privacy <udid> grant <service>
//! <bundle id>` can answer before an app starts, so an agent's first
//! screenshot is the app and not a system alert. Granting is
//! `fios_sim::privacy::grant`.

use crate::error::FiosError;

/// What `simctl privacy` grants on Xcode 27.2 (`xcrun simctl help privacy`),
/// sorted by name. "all" grants every one of them.
pub const SERVICES: &[(&str, &str)] = &[
    ("all", "every service below"),
    ("calendar", "Calendar (EventKit events)"),
    ("contacts", "Contacts, full access"),
    ("contacts-limited", "Contacts, basic info only"),
    ("location", "Location while the app is in use"),
    ("location-always", "Location at all times"),
    ("media-library", "Apple Music and media library"),
    ("microphone", "Microphone"),
    ("motion", "Motion and fitness"),
    ("photos", "Photo library, full access (iOS 26.5 ignored this grant in the probe; iOS 27.0 honours it)"),
    ("photos-add", "Adding to the photo library"),
    ("reminders", "Reminders"),
    ("siri", "Siri"),
];

/// Prompts `simctl privacy` cannot answer, measured on iOS 27.0 with
/// scripts/privacy-probe: each stayed undetermined after every grant.
pub const NOT_COVERED: &[(&str, &str)] = &[
    (
        "notifications",
        "simctl privacy has no notifications service; the app still asks. In UI tests, tap Allow on the alert, or have the app skip the request in test builds.",
    ),
    ("camera", "simctl privacy has no camera service; the app still asks (and the simulator has no camera)."),
    ("speech", "simctl privacy has no speech-recognition service; the app still asks."),
    ("tracking", "simctl privacy has no App Tracking Transparency service; the app still asks."),
    ("bluetooth", "nothing to grant: the simulator already reports Bluetooth as allowed, so no prompt appears."),
];

/// What "all" expands to. `simctl privacy grant all` itself writes one
/// kTCCServiceAll row that apps do not honour (measured on iOS 27.0), so
/// fast-ios grants each service on its own.
pub const ALL_EXPANDED: &[&str] =
    &["calendar", "contacts", "location", "photos", "media-library", "microphone", "motion", "reminders", "siri"];

/// The description of a grantable service.
pub fn service(name: &str) -> Option<&'static str> {
    SERVICES.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
}

fn not_covered(name: &str) -> Option<&'static str> {
    NOT_COVERED.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
}

/// Checks names before anything runs; returns them lowercased, in order,
/// without duplicates. Unknown or ungrantable names are `invalid_arguments`.
pub fn validate(names: &[String]) -> Result<Vec<String>, FiosError> {
    let mut out: Vec<String> = Vec::new();
    for raw in names {
        let name = raw.to_lowercase();
        if service(&name).is_some() {
            if !out.contains(&name) {
                out.push(name);
            }
        } else if let Some(why) = not_covered(&name) {
            return Err(FiosError::invalid(format!("--grant {name}: {why}")));
        } else {
            let all: Vec<&str> = SERVICES.iter().map(|(n, _)| *n).collect();
            return Err(FiosError::invalid(format!(
                "--grant {raw} is not a permission simctl privacy knows. Use one of: {}.",
                all.join(", ")
            )));
        }
    }
    Ok(out)
}

/// The simctl services `names` resolves to, "all" expanded, without duplicates.
pub fn expand(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let items: Vec<&str> = if n == "all" { ALL_EXPANDED.to_vec() } else { vec![n.as_str()] };
        for i in items {
            if !out.iter().any(|o| o == i) {
                out.push(i.to_string());
            }
        }
    }
    out
}

/// One line for help texts.
pub fn help_line() -> String {
    let names: Vec<&str> = SERVICES.iter().map(|(n, _)| *n).filter(|n| *n != "all").collect();
    format!(
        "Grantable: {}, or all. Not grantable (the app still asks): notifications, camera, speech, tracking. Bluetooth needs no grant on the simulator.",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn services_are_sorted() {
        let names: Vec<&str> = SERVICES.iter().map(|(n, _)| *n).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn validate_lowercases_and_dedupes() {
        assert_eq!(validate(&s(&["Photos", "photos", "location"])).unwrap(), s(&["photos", "location"]));
        let e = validate(&s(&["camera"])).unwrap_err();
        assert_eq!(e.code(), "invalid_arguments");
        assert!(e.to_string().starts_with("--grant camera: simctl privacy has no camera service"));
        let e = validate(&s(&["Bogus"])).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("--grant Bogus is not a permission simctl privacy knows. Use one of: all, calendar,")
        );
    }

    #[test]
    fn expand_all() {
        assert_eq!(expand(&s(&["photos", "all"]))[0], "photos");
        assert_eq!(expand(&s(&["all"])).len(), 9);
        assert!(help_line().starts_with("Grantable: calendar, contacts, contacts-limited,"));
    }
}
