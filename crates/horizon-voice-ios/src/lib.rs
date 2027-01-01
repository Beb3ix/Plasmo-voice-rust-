//! Native iOS audio integration for TAD Voice.
//!
//! The crate is intentionally iOS-only at the API level. On other targets it
//! compiles as an empty crate so the portable workspace remains testable.
#[cfg(target_os = "ios")]
pub mod audio;
#[cfg(target_os = "ios")]
pub mod bridge;
