# Horizon integration snapshot

These files are the exact Horizon-side integration snapshots from the source branch `feat/plasmo-voice-native-port` in `Beb3ix/26.3-rust-ios`, at commit `913b0782484ed299c296c9b9d092f30fe206678f`.

They are retained here so the native voice implementation, UDP/session wiring, iOS audio hooks and in-game Voice panel are not lost during the repository move.

**These are reference copies, not a standalone compilable Horizon checkout.** The top-level workspace builds only the portable voice crates. Horizon integration files depend on the rest of the Horizon repository and must be applied to a matching Horizon checkout.

Key integration points:
- `crates/horizon-client/src/game/remote.rs`: protocol control channel, UDP session and remote voice state.
- `crates/horizon-client/src/audio.rs`: game audio integration and voice audio hooks.
- `crates/horizon-client/src/game/touch.rs`: separate in-game Voice button and settings panel.
- `crates/horizon-ios/src/ios.rs` and `lib.rs`: iOS audio-session preparation.
- `packaging/ios/Info.plist`: iOS microphone usage declaration.

The current panel includes connection status and a microphone transmission toggle. It does not yet implement complete receive disable, push-to-talk, mute/deafen or volume controls.

## Native HMOD prototype

A first native-mod project now lives in [`hmod/`](hmod/README.md). It uses the public Horizon 26.3 mod API to draw a Voice badge, hit-test the HUD pointer area, and open a touch-operable diagnostic panel. A manual GitHub Actions workflow (`.github/workflows/hmod-prototype.yml`) generates a native project against a published signed Horizon SDK, enables its documented UDP permission, and packages a UI-plus-UDP-socket test `.hmod`.

This prototype is not yet a working voice client. It has no microphone capture, audio playback or Plasmo Voice session. The HMOD workflow targets a public Horizon 26.3 fork revision for API validation; Voxel's exact embedded engine and matching Mixins commits have not been identified, and iOS touch-to-pointer behaviour still needs device validation.
