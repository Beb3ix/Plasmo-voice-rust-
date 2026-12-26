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
