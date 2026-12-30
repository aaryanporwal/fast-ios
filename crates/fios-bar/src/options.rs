//! Launch flags, the same ones the Swift app took, for checking the design
//! without clicking:
//!
//! - `--fixture <name>`: a canned state (`loading`, `empty`, `error`,
//!   `banner`, the onboarding's `checks-fail`, `login-approval`, `finished`,
//!   and the new ones in [`Fixture`]).
//! - `--appearance light|dark`: force the theme.
//! - `--open-menu`: open the menu bar window after launch and print its
//!   window number (`fastiosbar panel-window N`) and the item's frame
//!   (`fastiosbar status-rect x,y,w,h`).
//! - `--keep-open`: clicks elsewhere do not close the window.
//! - `--label-snapshots <dir>` (also `--label-dir <dir>`): write the menu bar
//!   label in each mode as `label-<mode>-<light|dark>.png`.
//! - `--onboarding`: show the first-launch window again (and print
//!   `fastiosbar onboarding-window N`).
//! - `--onboarding-page <n>`: open it at page n.
//! - `--no-intro`: open the first-launch window without the tiger intro.
//! - `--show-window`: the menu in a normal window, as when the icon is hidden.
//! - `--self-test`: click through onboarding and the panel, then quit; exit
//!   code 0 when everything worked (see [`crate::self_test`]).
//! - `--self-test-update`: click Update and Sparkle's buttons; the app is
//!   replaced and quit when everything works.
//! - `--claude-working`: the Connect Claude Code progress row.
//!
//! Lines the hooks print go to stderr; scripts read them with `2>&1`.

use std::path::PathBuf;

use crate::source::fixture::Fixture;

/// A forced appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    /// Light.
    Light,
    /// Dark.
    Dark,
}

/// Parsed flags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchOptions {
    /// `--fixture`.
    pub fixture: Option<Fixture>,
    /// `--appearance`.
    pub appearance: Option<Appearance>,
    /// `--open-menu`.
    pub open_menu: bool,
    /// `--keep-open`.
    pub keep_open: bool,
    /// `--label-snapshots` / `--label-dir`.
    pub label_dir: Option<PathBuf>,
    /// `--onboarding`.
    pub show_onboarding: bool,
    /// `--show-window`.
    pub show_window: bool,
    /// `--onboarding-page`.
    pub onboarding_page: usize,
    /// `--claude-working`.
    pub claude_working: bool,
    /// `--no-intro`.
    pub no_intro: bool,
    /// `--self-test`.
    pub self_test: bool,
    /// `--self-test-update`: canned data, but the real Sparkle.
    pub self_test_update: bool,
}

impl LaunchOptions {
    /// Parses the process arguments (the first one is the program).
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let args: Vec<String> = args.into_iter().map(Into::into).collect();
        let value = |flag: &str| -> Option<String> {
            let i = args.iter().position(|a| a == flag)?;
            args.get(i + 1).cloned()
        };
        let has = |flag: &str| args.iter().any(|a| a == flag);
        let fixture = value("--fixture").and_then(|v| {
            let parsed = Fixture::from_name(&v);
            if parsed.is_none() {
                tracing::warn!("unknown fixture {v:?}; known: {}", Fixture::ALL.map(Fixture::name).join(", "));
            }
            parsed
        });
        let appearance = value("--appearance").and_then(|v| match v.as_str() {
            "dark" => Some(Appearance::Dark),
            "light" => Some(Appearance::Light),
            _ => None,
        });
        let self_test = has("--self-test");
        let self_test_update = has("--self-test-update");
        LaunchOptions {
            // Canned data, so a self test never changes this Mac.
            fixture: match (self_test, self_test_update) {
                (true, _) => Some(Fixture::FirstLaunch),
                (_, true) => Some(Fixture::Sample),
                _ => fixture,
            },
            appearance,
            open_menu: has("--open-menu"),
            keep_open: self_test || self_test_update || has("--keep-open"),
            label_dir: value("--label-snapshots").or_else(|| value("--label-dir")).map(PathBuf::from),
            show_onboarding: has("--onboarding"),
            show_window: has("--show-window"),
            onboarding_page: value("--onboarding-page").and_then(|v| v.parse().ok()).unwrap_or(0),
            claude_working: has("--claude-working"),
            no_intro: has("--no-intro"),
            self_test,
            self_test_update,
        }
    }

    /// Launched for a screenshot or a test: no first-launch setup, no
    /// daemon.
    pub fn is_debug_launch(&self) -> bool {
        self.fixture.is_some() || self.open_menu || self.show_window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_flag() {
        let o = LaunchOptions::parse([
            "FastIOSBar",
            "--fixture",
            "banner",
            "--appearance",
            "dark",
            "--open-menu",
            "--keep-open",
            "--label-snapshots",
            "/tmp/labels",
            "--onboarding",
            "--onboarding-page",
            "2",
            "--show-window",
            "--claude-working",
            "--no-intro",
        ]);
        assert_eq!(o.fixture, Some(Fixture::Banner));
        assert_eq!(o.appearance, Some(Appearance::Dark));
        assert!(o.open_menu && o.keep_open && o.show_onboarding && o.show_window && o.claude_working && o.no_intro);
        assert_eq!(o.label_dir, Some(PathBuf::from("/tmp/labels")));
        assert_eq!(o.onboarding_page, 2);
        assert!(o.is_debug_launch());
    }

    #[test]
    fn self_test_uses_canned_data() {
        let o = LaunchOptions::parse(["FastIOSBar", "--self-test"]);
        assert!(o.self_test && o.keep_open && o.is_debug_launch());
        assert_eq!(o.fixture, Some(Fixture::FirstLaunch));
        let o = LaunchOptions::parse(["FastIOSBar", "--self-test", "--fixture", "sample"]);
        assert_eq!(o.fixture, Some(Fixture::FirstLaunch));
    }

    #[test]
    fn label_dir_alias_and_defaults() {
        let o = LaunchOptions::parse(["FastIOSBar", "--label-dir", "/x"]);
        assert_eq!(o.label_dir, Some(PathBuf::from("/x")));
        let o = LaunchOptions::parse(["FastIOSBar"]);
        assert_eq!(o, LaunchOptions::default());
        assert!(!o.is_debug_launch());
    }

    #[test]
    fn onboarding_fixtures_parse() {
        let o = LaunchOptions::parse(["FastIOSBar", "--fixture", "checks-fail", "--appearance", "sepia"]);
        assert_eq!(o.fixture, Some(Fixture::ChecksFail));
        assert_eq!(o.appearance, None);
        assert_eq!(LaunchOptions::parse(["FastIOSBar", "--fixture", "nope"]).fixture, None);
        // A flag without its value is ignored.
        assert_eq!(LaunchOptions::parse(["FastIOSBar", "--fixture"]).fixture, None);
    }
}
