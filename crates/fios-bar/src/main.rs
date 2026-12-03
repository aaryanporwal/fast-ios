//! The fast-ios menu bar app, drawn with GPUI.
//!
//! The bar is a client of `fiosd`: a [`source::BarSource`] pushes events,
//! [`state`] turns them into GPUI entities, and the views draw them. The
//! only AppKit code is the status item itself (the `gpui-status-item`
//! crate) and the login item call in [`app_setup`].

mod bytes;
mod label;
mod model;
mod options;
mod settings;
mod source;
mod state;

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FASTIOSBAR_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,fios_bar=info")),
        )
        .init();
    let options = options::LaunchOptions::parse(std::env::args());
    tracing::info!(?options, "starting");
}
