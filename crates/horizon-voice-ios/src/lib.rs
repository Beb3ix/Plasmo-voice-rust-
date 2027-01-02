//! Native iOS audio integration for TAD Voice.
//! The bounded SPSC ring and streaming playback conversion are host-testable.
pub mod lifecycle;
pub mod ring;
pub mod playback;
#[cfg(target_os="ios")] pub mod audio;
#[cfg(target_os="ios")] pub mod bridge;
