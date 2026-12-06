//! The Mac's memory, read from the kernel.

use fios_core::model::MemoryStatus;

/// The kernel's memory pressure level and the memory the VM can hand out
/// without paging (free + inactive + speculative + purgeable pages).
pub fn status() -> MemoryStatus {
    let (available_mb, total_mb, level) = crate::sys::memory();
    let pressure = match level {
        4 => "critical",
        2 => "warning",
        _ => "normal",
    };
    MemoryStatus { available_mb, total_mb, pressure: pressure.into() }
}
