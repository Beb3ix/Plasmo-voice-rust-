//! Native iOS audio integration for TAD Voice.
//! The bounded SPSC ring is platform-neutral and tested on host targets.
pub mod ring;
#[cfg(target_os = "ios")] pub mod audio;
#[cfg(target_os = "ios")] pub mod bridge;
