//! Reads `.app` bundles in-process: Info.plist, Mach-O load commands,
//! entitlements (code signature and `__TEXT,__entitlements`), and project
//! fingerprints for the app cache. No `otool`, no `codesign`: inspecting an
//! app starts no process.
//!
//! # Public API
//!
//! - [`app`]: `locate_app(path) -> Result<PathBuf>` (a `.app`, or the
//!   newest simulator `.app` under a folder), `inspect(&Path) ->
//!   Result<AppFacts>` (re-exported at the crate root), and
//!   `inspect_files(name, &impl AppFiles)`, the same for files not on disk.
//! - [`macho`]: `read_file(&Path) -> Option<BinaryInfo>`, `read(ReadRef)`,
//!   `BinaryInfo { dylibs, entitlements_section, signature_entitlements,
//!   signature_der_entitlements }` with `system_frameworks()` and
//!   `entitlement_keys()`; `system_framework(install_name)`,
//!   `signature_entitlements(superblob)`, `der_entitlement_keys`,
//!   `plist_keys`, `plist_dict`.
//! - [`fingerprint`]: `compute(folder, &FingerprintOptions) ->
//!   Result<AppFingerprint, FingerprintError>`, `project_id(folder)`,
//!   `AppFingerprint`, `Kind`, `FingerprintDiff`, `NotCacheable`,
//!   `FingerprintError` (converts into `FiosError`), `digest`,
//!   `git_blob_id`, `blob_input`, `check_pinned`, `xcode_version`,
//!   `host_arch`, `settings`.
//!
//! The default feature `host` is everything that needs a Mac or a disk
//! (`inspect`, `locate_app`, [`fingerprint`]). Without it the crate compiles
//! to WebAssembly; fios-wasm uses it that way for the website.
//!
//! [`AppFacts`](fios_core::profile::AppFacts) is defined in fios-core so the
//! profile logic stays pure; this crate produces it.
#![forbid(unsafe_code)]

pub mod app;
#[cfg(feature = "host")]
pub mod fingerprint;
pub mod macho;

pub use app::{AppFiles, inspect_files};
#[cfg(feature = "host")]
pub use app::{inspect, locate_app};
#[cfg(feature = "host")]
pub use fingerprint::{AppFingerprint, FingerprintDiff, FingerprintError, FingerprintOptions, NotCacheable};
