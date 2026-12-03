//! Higher-level operations: run, heal, auto mode, doctor, bench, self-update.
#![forbid(unsafe_code)]

pub mod auto_mode;
pub mod heal_store;
pub mod healer;
pub mod watcher;

#[cfg(test)]
mod testutil;
