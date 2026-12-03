//! Higher-level operations: run, heal, auto mode, doctor, bench, self-update.
#![forbid(unsafe_code)]

pub mod auto_mode;
pub mod claude_code_plugin;
pub mod doctor;
pub mod heal_store;
pub mod healer;
pub mod homebrew_app;
pub mod self_update;
pub mod watcher;

#[cfg(test)]
mod testutil;
