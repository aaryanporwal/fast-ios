//! Higher-level operations: run, heal, auto mode, doctor, bench, self-update.
#![forbid(unsafe_code)]

pub mod heal_store;
pub mod healer;

#[cfg(test)]
mod testutil;
