//! What `--keep` accepts: a category ID as `fast-ios catalog` shows it in
//! brackets (`widgets`), a category's full label (`Widgets & Wallpaper`), or
//! one service's launchd label (`com.apple.chronod`). Anything else is
//! refused with the list of valid names, instead of being silently ignored.

use crate::catalog;
use crate::error::FiosError;
use crate::never_disable;

/// Labels for one name, or None when the name is unknown. Case and the
/// spacing around "&" do not matter for categories.
pub fn labels_for(name: &str) -> Option<Vec<String>> {
    let trimmed = name.trim_matches(|c: char| c == ' ' || c == '\t');
    if catalog::is_slimmable(trimmed) {
        return Some(vec![trimmed.to_string()]);
    }
    // Never turned off anyway: keeping it is a harmless no-op.
    if never_disable::is_protected(trimmed) {
        return Some(Vec::new());
    }
    let key = normalise(trimmed);
    catalog::categories()
        .iter()
        .find(|c| normalise(&c.id) == key || normalise(&c.name) == key)
        .map(|c| c.labels.iter().filter(|l| catalog::is_slimmable(l)).cloned().collect())
}

/// Lower case, " and " as "&", no whitespace.
pub fn normalise(s: &str) -> String {
    s.to_lowercase().replace(" and ", "&").chars().filter(|c| !c.is_whitespace()).collect()
}

/// Every name expanded to `(label, given name)`; unknown names are dropped.
/// Used where a name was already checked (the profile builders).
pub fn expand(names: &[String]) -> Vec<(String, String)> {
    names
        .iter()
        .flat_map(|name| labels_for(name).unwrap_or_default().into_iter().map(move |l| (l, name.clone())))
        .collect()
}

/// Checks every name; fails with a usage error for the first unknown one,
/// listing the valid category IDs.
pub fn validate(names: &[String]) -> Result<(), FiosError> {
    match names.iter().find(|n| labels_for(n).is_none()) {
        Some(name) => Err(FiosError::usage(unknown_message(name))),
        None => Ok(()),
    }
}

pub fn unknown_message(name: &str) -> String {
    let ids: Vec<&str> = catalog::categories().iter().map(|c| c.id.as_str()).collect();
    format!(
        "--keep does not know \"{name}\". Nothing was changed. Use a category ID ({}), a category name from `fast-ios catalog`, or a service label such as com.apple.chronod.",
        ids.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_resolve() {
        assert_eq!(labels_for("com.apple.chronod").unwrap(), ["com.apple.chronod"]);
        assert_eq!(labels_for("com.apple.SpringBoard").unwrap(), Vec::<String>::new());
        let by_id = labels_for("widgets").unwrap();
        assert_eq!(labels_for("Widgets & Wallpaper").unwrap(), by_id);
        assert_eq!(labels_for("  widgets and wallpaper ").unwrap(), by_id);
        assert_eq!(labels_for("WIDGETS&WALLPAPER").unwrap(), by_id);
        assert!(labels_for("not.a.thing").is_none());
    }

    #[test]
    fn validate_refuses_unknown() {
        assert!(validate(&["widgets".into(), "com.apple.healthd".into()]).is_ok());
        let e = validate(&["widgets".into(), "nope".into()]).unwrap_err();
        assert_eq!(e.code(), "usage");
        assert!(
            e.to_string()
                .starts_with("--keep does not know \"nope\". Nothing was changed. Use a category ID (widgets, siri,")
        );
    }

    #[test]
    fn expand_drops_unknown() {
        let e = expand(&["com.apple.healthd".into(), "bogus".into()]);
        assert_eq!(e, [("com.apple.healthd".to_string(), "com.apple.healthd".to_string())]);
    }
}
