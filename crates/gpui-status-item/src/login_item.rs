//! "Open at login" for the running app, through `SMAppService.mainApp`.
//!
//! The app must be a signed bundle for macOS to register it; a binary run
//! from a build folder reports [`LoginItemState::Unavailable`]. The first
//! time an app turns it on, macOS shows its "Background item added" notice,
//! and the person can switch it off again under System Settings > General >
//! Login Items & Extensions ([`open_settings`]).
//!
//! ```no_run
//! use gpui_status_item::login_item::{self, LoginItemState};
//!
//! if login_item::state() == LoginItemState::Off {
//!     if let Err(e) = login_item::set(true) {
//!         eprintln!("{e}");
//!     }
//! }
//! ```

/// Whether the app opens at login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginItemState {
    /// Registered and allowed.
    On,
    /// Not registered.
    Off,
    /// Registered, waiting for the person to allow it in System Settings.
    NeedsApproval,
    /// Not a bundle macOS can register, or not macOS.
    Unavailable,
}

/// The current state.
pub fn state() -> LoginItemState {
    imp::state()
}

/// Registers (`true`) or unregisters (`false`) the app. The error is
/// macOS's description, written for people.
pub fn set(on: bool) -> Result<(), String> {
    imp::set(on)
}

/// Opens System Settings at Login Items & Extensions.
pub fn open_settings() {
    imp::open_settings();
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    use super::LoginItemState;

    pub(super) fn state() -> LoginItemState {
        // SAFETY: `mainAppService` and `status` take no arguments and are
        // documented as callable from any thread.
        let status = unsafe { SMAppService::mainAppService().status() };
        match status {
            SMAppServiceStatus::Enabled => LoginItemState::On,
            SMAppServiceStatus::RequiresApproval => LoginItemState::NeedsApproval,
            SMAppServiceStatus::NotFound => LoginItemState::Unavailable,
            _ => LoginItemState::Off,
        }
    }

    pub(super) fn set(on: bool) -> Result<(), String> {
        // SAFETY: as above; the error out-parameter is handled by objc2.
        let result = unsafe {
            let service = SMAppService::mainAppService();
            if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() }
        };
        result.map_err(|e| e.localizedDescription().to_string())
    }

    pub(super) fn open_settings() {
        // SAFETY: a class method with no arguments.
        unsafe { SMAppService::openSystemSettingsLoginItems() };
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::LoginItemState;

    pub(super) fn state() -> LoginItemState {
        LoginItemState::Unavailable
    }

    pub(super) fn set(_on: bool) -> Result<(), String> {
        Err("Opening at login is set up on macOS only.".into())
    }

    pub(super) fn open_settings() {}
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unavailable_off_macos() {
        assert_eq!(super::state(), super::LoginItemState::Unavailable);
        assert!(super::set(true).is_err());
    }
}
