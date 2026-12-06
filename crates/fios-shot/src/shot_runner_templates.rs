//! The XCTest UI-test bundle fast-ios builds once (per Xcode version) to
//! read a screen's accessibility tree. Public API only:
//! `XCUIApplication(bundleIdentifier:)` and `XCUIElement.snapshot()`.
//!
//! The sources live in `crates/fios-shot/runner/` and are embedded here, so
//! the CLI stays a single binary. `xcodebuild` compiles them on the user's
//! Mac at run time; cargo never does.
//!
//! The files on disk end with a newline; the Swift templates did not. The
//! accessors below drop that one newline, so the text written to the
//! staging project, and the cache key hashed from it, are byte for byte
//! what the Swift fast-ios used (a runner it built is reused).

const TEST_SOURCE_FILE: &str = include_str!("../runner/AXSnapshotTests.swift");
const PROJECT_FILE: &str = include_str!("../runner/project.pbxproj");
const SCHEME_FILE: &str = include_str!("../runner/FastIOSAXRunner.xcscheme");

fn trim_final_newline(s: &'static str) -> &'static str {
    s.strip_suffix('\n').unwrap_or(s)
}

/// `Tests/AXSnapshotTests.swift`: `testSnapshot` (one read) and
/// `testSession` (serves `req-*.json` requests until idle or `stop`).
pub fn test_source() -> &'static str {
    trim_final_newline(TEST_SOURCE_FILE)
}

/// `FastIOSAXRunner.xcodeproj/project.pbxproj`.
pub fn project() -> &'static str {
    trim_final_newline(PROJECT_FILE)
}

/// `FastIOSAXRunner.xcodeproj/xcshareddata/xcschemes/FastIOSAXRunner.xcscheme`.
pub fn scheme() -> &'static str {
    trim_final_newline(SCHEME_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_template_keeps_both_tests_and_the_request_protocol() {
        let src = test_source();
        assert!(src.contains("func testSnapshot()"));
        assert!(src.contains("func testSession()"));
        assert!(src.contains("FASTIOS_SESSION_DIR"));
        assert!(src.contains("hasPrefix(\"req-\")"));
    }

    #[test]
    fn templates_match_the_swift_strings() {
        // Swift's multi-line raw strings start after the opening line break
        // and stop before the closing one.
        assert!(test_source().starts_with("import XCTest\n"));
        assert!(test_source().ends_with("    }\n}"));
        assert!(project().starts_with("// !$*UTF8*$!\n{"));
        assert!(project().ends_with("rootObject = A10000000000000000000040;\n}"));
        assert!(project().contains("\tarchiveVersion = 1;"), "the project keeps its tabs");
        assert!(scheme().starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(scheme().ends_with("</Scheme>"));
        assert!(!test_source().ends_with('\n') && !project().ends_with('\n') && !scheme().ends_with('\n'));
    }

    #[test]
    fn project_and_scheme_agree_on_the_target() {
        assert!(project().contains("FastIOSAXRunner.xctest"));
        assert!(scheme().contains("BlueprintIdentifier = \"A10000000000000000000030\""));
        assert!(project().contains("A10000000000000000000030 /* FastIOSAXRunner */"));
    }
}
