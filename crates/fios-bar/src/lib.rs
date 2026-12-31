//! The fast-ios menu bar app, drawn with GPUI.
//!
//! The bar is a client of `fiosd`, or works directly with the engine crates
//! when there is no daemon: a [`source::BarSource`] pushes events,
//! [`state`] turns them into GPUI entities, and the views draw them. The
//! only AppKit code is the status item itself (the `gpui-status-item`
//! crate, which also holds the login item call).
//!
//! The library holds everything; the `FastIOSBar` binary only calls
//! [`main`]. Code that feeds the bar from `fiosd` targets [`source`] (the
//! [`source::BarSource`] trait and its events) and [`model`] (the view model).

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod app;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod app_setup;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod assets;
pub mod bytes;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod events;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod fit;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod intro;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod intro_outline;
pub mod label;
pub mod model;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod notify;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod onboarding;
pub mod options;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod panel;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod quit_flow;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod self_test;
pub mod settings;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod sim_row;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod simulator_notice;
pub mod source;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod sparkle;
pub mod state;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod status;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod theme;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod tiger;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod update_notice;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod widgets;

/// Sets up logging, reads the flags and runs the app until it quits.
pub fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FASTIOSBAR_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,fios_bar=info")),
        )
        .init();
    let options = options::LaunchOptions::parse(std::env::args());
    tracing::info!(?options, "starting");
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    app::run(options);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    tracing::error!("the menu bar app runs on macOS (and on Linux, in a window)");
}
