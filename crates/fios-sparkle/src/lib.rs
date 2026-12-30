//! The Sparkle updater (<https://sparkle-project.org>) for the menu bar app.
//!
//! `cargo xtask bundle` puts `Sparkle.framework` in the app and the feed and
//! public key in its Info.plist. [`Updater::start`] loads the framework when
//! the app runs, so nothing links against it: a build without it (Homebrew,
//! `cargo run`, Linux) still works and updates the old way.
//!
//! The app asks quietly with [`Updater::look`] and shows its own button;
//! [`Updater::update`] opens Sparkle's window, which downloads, checks the
//! signature, quits the app, replaces it and opens the new one, and says so
//! when any of that fails.
//!
//! Everything here runs on the main thread. Events can arrive while Sparkle
//! or AppKit is in the middle of something, so a handler should only pass
//! them on. For the same reason, call `look` and `update` from outside any
//! UI framework's own update.

/// What Sparkle reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A newer version is out, such as "1.3.0".
    Found(String),
    /// This is the newest version.
    UpToDate,
    /// The check or update ended; the text says why when it failed.
    Finished(Option<String>),
    /// Sparkle is about to quit the app and open the new version.
    Relaunching,
}

/// The running updater. Dropping it stops the events.
pub struct Updater(imp::Updater);

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Updater")
    }
}

impl Updater {
    /// Starts Sparkle. `None` when this app was built without it; an error
    /// when it is there but does not start.
    pub fn start(on_event: impl Fn(Event) + 'static) -> Option<Result<Updater, String>> {
        imp::Updater::start(Box::new(on_event)).map(|r| r.map(Updater))
    }

    /// Asks for the newest version and shows nothing. False when Sparkle is
    /// busy; no events follow then.
    pub fn look(&self) -> bool {
        self.0.look()
    }

    /// Opens Sparkle's update window, or brings it to the front. False when
    /// Sparkle would ignore the request, as it does during a check.
    pub fn update(&self) -> bool {
        self.0.update()
    }
}

/// Sparkle has a window open with a default button, such as Install Update.
/// For the release test.
pub fn has_default_button() -> bool {
    imp::has_default_button()
}

/// Clicks that button, when there is one. For the release test.
pub fn click_default_button() {
    imp::click_default_button();
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::Event;

    pub(super) enum Updater {}

    impl Updater {
        pub(super) fn start(_: Box<dyn Fn(Event)>) -> Option<Result<Self, String>> {
            None
        }

        pub(super) fn look(&self) -> bool {
            match *self {}
        }

        pub(super) fn update(&self) -> bool {
            match *self {}
        }
    }

    pub(super) fn has_default_button() -> bool {
        false
    }

    pub(super) fn click_default_button() {}
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
    use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSButtonCell};
    use objc2_foundation::{NSBundle, NSError, NSString};

    use super::Event;

    /// `SUNoUpdateError`, `SUInstallationCanceledError`: how a check with
    /// nothing new and a cancelled update end. Neither is a failure.
    const NOT_FAILURES: [isize; 2] = [1001, 4007];

    struct Ivars {
        on_event: Box<dyn Fn(Event)>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and the class
        // does not implement Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "FastIOSSparkleDelegate"]
        #[ivars = Ivars]
        struct Delegate;

        /// Methods of `SPUUpdaterDelegate`, which are all optional: Sparkle
        /// looks for each by name.
        impl Delegate {
            // SAFETY: the signatures are those in SPUUpdaterDelegate.h.
            #[unsafe(method(updater:didFindValidUpdate:))]
            fn did_find(&self, _updater: &AnyObject, item: &AnyObject) {
                // SAFETY: `displayVersionString` is a nonnull NSString
                // property of SUAppcastItem.
                let version: Retained<NSString> = unsafe { msg_send![item, displayVersionString] };
                (self.ivars().on_event)(Event::Found(version.to_string()));
            }

            #[unsafe(method(updaterDidNotFindUpdate:error:))]
            fn did_not_find(&self, _updater: &AnyObject, _error: &NSError) {
                (self.ivars().on_event)(Event::UpToDate);
            }

            #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
            fn did_finish(&self, _updater: &AnyObject, _check: isize, error: Option<&NSError>) {
                let failure =
                    error.filter(|e| !NOT_FAILURES.contains(&e.code())).map(|e| e.localizedDescription().to_string());
                (self.ivars().on_event)(Event::Finished(failure));
            }

            #[unsafe(method(updaterWillRelaunchApplication:))]
            fn will_relaunch(&self, _updater: &AnyObject) {
                (self.ivars().on_event)(Event::Relaunching);
            }
        }
    );

    pub(super) struct Updater {
        /// `SPUStandardUpdaterController`: the updater with Sparkle's windows.
        _controller: Retained<AnyObject>,
        updater: Retained<AnyObject>,
        /// Sparkle holds it weakly.
        _delegate: Retained<Delegate>,
    }

    impl Updater {
        pub(super) fn start(on_event: Box<dyn Fn(Event)>) -> Option<Result<Self, String>> {
            let mtm = MainThreadMarker::new()?;
            let frameworks = NSBundle::mainBundle().privateFrameworksPath()?;
            let path = std::path::Path::new(&frameworks.to_string()).join("Sparkle.framework");
            if !path.exists() {
                return None;
            }
            Some(Self::load(mtm, &path.to_string_lossy(), on_event))
        }

        fn load(mtm: MainThreadMarker, path: &str, on_event: Box<dyn Fn(Event)>) -> Result<Self, String> {
            let bundle = NSBundle::bundleWithPath(&NSString::from_str(path)).ok_or("Sparkle.framework is damaged")?;
            // SAFETY: loads the framework the app was signed with.
            unsafe { bundle.loadAndReturnError() }.map_err(|e| e.localizedDescription().to_string())?;
            let class = AnyClass::get(c"SPUStandardUpdaterController").ok_or("Sparkle has no updater class")?;

            let delegate = Delegate::alloc(mtm).set_ivars(Ivars { on_event });
            // SAFETY: NSObject's plain init.
            let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
            // SAFETY: the designated initializer and the `updater` property in
            // SPUStandardUpdaterController.h, called on the main thread. Not
            // started here, so a failure is ours to report.
            let (controller, updater) = unsafe {
                let controller: Allocated<AnyObject> = msg_send![class, alloc];
                let controller: Retained<AnyObject> = msg_send![
                    controller,
                    initWithStartingUpdater: Bool::NO,
                    updaterDelegate: &*delegate,
                    userDriverDelegate: None::<&AnyObject>,
                ];
                let updater: Retained<AnyObject> = msg_send![&*controller, updater];
                (controller, updater)
            };
            // SAFETY: `-[SPUUpdater startUpdater:]` returns BOOL with an error
            // out-parameter, which objc2 turns into a Result.
            let started: Result<(), Retained<NSError>> = unsafe { msg_send![&*updater, startUpdater: _] };
            started.map_err(|e| e.localizedDescription().to_string())?;
            Ok(Self { _controller: controller, updater, _delegate: delegate })
        }

        pub(super) fn look(&self) -> bool {
            // SAFETY: a BOOL property and a method without arguments, on the
            // main thread (`Updater` is not Send).
            unsafe {
                let busy: bool = msg_send![&*self.updater, sessionInProgress];
                if !busy {
                    let _: () = msg_send![&*self.updater, checkForUpdateInformation];
                }
                !busy
            }
        }

        pub(super) fn update(&self) -> bool {
            // SAFETY: a BOOL property and a method without arguments, on the
            // main thread.
            unsafe {
                let can: bool = msg_send![&*self.updater, canCheckForUpdates];
                if can {
                    let _: () = msg_send![&*self.updater, checkForUpdates];
                }
                can
            }
        }
    }

    /// The app's own windows are GPUI's, which have no default button.
    fn default_button() -> Option<Retained<NSButtonCell>> {
        let mtm = MainThreadMarker::new()?;
        let windows = NSApplication::sharedApplication(mtm).windows().to_vec();
        windows.iter().filter(|w| w.isVisible()).find_map(|w| w.defaultButtonCell().filter(|c| c.isEnabled()))
    }

    pub(super) fn has_default_button() -> bool {
        default_button().is_some()
    }

    pub(super) fn click_default_button() {
        if let Some(cell) = default_button() {
            // SAFETY: NSCell's click, with no sender.
            unsafe { cell.performClick(None) };
        }
    }
}
