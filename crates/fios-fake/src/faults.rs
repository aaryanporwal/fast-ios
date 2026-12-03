//! Faults: scripted ("the third simctl boot fails") and random ("one boot
//! in ten fails"), both deterministic.
//!
//! A [`Trigger`] pairs a [`Matcher`] with an [`Action`]. Before each tool
//! runs, the fake checks its triggers in order; a matching one fires its
//! action (after `skip` matches, at most `times` times).

use std::time::Duration;

/// Which tool runs a trigger fires on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matcher {
    /// The tool's name: "simctl", "xcodebuild", "launchctl", "ps", ….
    /// `xcrun simctl …` and `xcrun xcodebuild …` count as simctl and
    /// xcodebuild. None matches every tool.
    pub tool: Option<String>,
    /// Words that must all appear among the arguments, in this order (not
    /// necessarily adjacent).
    pub args: Vec<String>,
}

impl Matcher {
    pub fn any() -> Self {
        Self::default()
    }

    pub fn tool(name: &str) -> Self {
        Self { tool: Some(name.into()), args: Vec::new() }
    }

    /// `simctl <subcommand> …`, such as `Matcher::simctl("boot")`.
    pub fn simctl(subcommand: &str) -> Self {
        Self::tool("simctl").with_args(&[subcommand])
    }

    /// `xcodebuild <action> …`.
    pub fn xcodebuild(action: &str) -> Self {
        Self::tool("xcodebuild").with_args(&[action])
    }

    /// Host `launchctl <subcommand> …`.
    pub fn launchctl(subcommand: &str) -> Self {
        Self::tool("launchctl").with_args(&[subcommand])
    }

    pub fn with_args(mut self, words: &[&str]) -> Self {
        self.args.extend(words.iter().map(|w| w.to_string()));
        self
    }

    /// `tool` and `args` are the tool's name and arguments after the fake
    /// unwrapped `xcrun` and simctl's `--set <path>`.
    pub fn matches(&self, tool: &str, args: &[String]) -> bool {
        if let Some(t) = &self.tool
            && t != tool
        {
            return false;
        }
        let mut it = args.iter();
        self.args.iter().all(|want| it.any(|a| a == want))
    }
}

/// Which simulator an action works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Udid(String),
    /// The UDID among the command's own arguments (`simctl boot <UDID>`,
    /// `xcodebuild -destination id=<UDID>`).
    Command,
    /// The first simulator, by UDID, in the default set.
    First,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Exit with this status and stderr; nothing else happens.
    Fail { status: i32, stderr: String },
    /// Answer this instead of running the tool.
    Respond { status: i32, stdout: String, stderr: String },
    /// Wait this long, then run the tool normally (a slow tool).
    Delay(Duration),
    /// Never finish: only the command's timeout or dropping it ends it.
    Hang,
    /// Delete the simulator first, then run the tool (a simulator deleted
    /// mid-operation: by Xcode, a user, another tool).
    DeleteDevice(Target),
    /// Shut the simulator down first, then run the tool.
    ShutdownDevice(Target),
    /// Run the tool, then delete the simulator before answering (it was
    /// deleted while the tool ran).
    DeleteDeviceAfter(Target),
    /// Empty /private/var/tmp first (overrides lost), then run the tool.
    WipeVarTmp,
    /// Restart the Mac first: every simulator stops, /private/var/tmp is
    /// emptied, LaunchAgents unload. Then run the tool.
    RebootMac,
}

/// A scripted fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub matcher: Matcher,
    pub action: Action,
    /// Matching runs to let through before firing.
    pub skip: u32,
    /// How many times to fire; None: every time.
    pub times: Option<u32>,
    pub(crate) seen: u32,
    pub(crate) fired: u32,
}

impl Trigger {
    pub fn new(matcher: Matcher, action: Action) -> Self {
        Self { matcher, action, skip: 0, times: Some(1), seen: 0, fired: 0 }
    }

    pub fn always(mut self) -> Self {
        self.times = None;
        self
    }

    pub fn times(mut self, n: u32) -> Self {
        self.times = Some(n);
        self
    }

    pub fn skip(mut self, n: u32) -> Self {
        self.skip = n;
        self
    }

    /// Counts a matching run; true when this one fires.
    pub(crate) fn hit(&mut self) -> bool {
        self.seen += 1;
        if self.seen <= self.skip {
            return false;
        }
        if let Some(t) = self.times
            && self.fired >= t
        {
            return false;
        }
        self.fired += 1;
        true
    }

    pub fn exhausted(&self) -> bool {
        self.times.is_some_and(|t| self.fired >= t)
    }
}

/// Faults drawn from the fake's seeded generator, per tool run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomFaults {
    /// Chance that a `simctl boot` fails.
    pub boot_failure: f64,
    /// Chance that a tool run is slow.
    pub slow: f64,
    /// A slow run takes up to this much longer.
    pub slow_max: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn matcher_checks_tool_and_ordered_words() {
        let m = Matcher::simctl("spawn").with_args(&["launchctl", "disable"]);
        assert!(m.matches("simctl", &args(&["spawn", "U", "launchctl", "disable", "system/x"])));
        assert!(!m.matches("simctl", &args(&["spawn", "U", "launchctl", "enable", "system/x"])));
        assert!(!m.matches("xcodebuild", &args(&["spawn", "launchctl", "disable"])));
        assert!(Matcher::any().matches("ps", &[]));
    }

    #[test]
    fn trigger_skips_then_fires_n_times() {
        let mut t = Trigger::new(Matcher::any(), Action::Hang).skip(1).times(2);
        assert_eq!([t.hit(), t.hit(), t.hit(), t.hit()], [false, true, true, false]);
        assert!(t.exhausted());
        let mut a = Trigger::new(Matcher::any(), Action::Hang).always();
        assert!((0..5).all(|_| a.hit()));
    }
}
