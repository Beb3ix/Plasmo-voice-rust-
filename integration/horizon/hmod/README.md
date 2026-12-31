# Plasmo Voice HMOD prototype

This is the first Horizon-native mod adapter prototype. It is deliberately separate from the portable workspace: Horizon's `mod_api` SDK is pinned to a particular game build and is fetched by `cargo horizon-mod`.

## Why this is native

The voice client needs a client-side UDP socket. Horizon's documented client API exposes UDP sockets to native mods when the manifest declares `[native] udp_socket = true`. A WebAssembly mod is sandboxed and is not the right first target for the Plasmo Voice network transport.

## Generate the exact build pin

Do not hand-write the `[native]` Horizon and Mixins commit pins. They must match the game build installed by the target launcher. From a machine with Rust and the Horizon mod tool:

```sh
cargo install --locked --git https://github.com/Cha0sCollective/Horizon cargo-horizon-mod
cargo horizon-mod new plasmo_voice --template native --horizon ae632edf48f6cae3ba52a5c81523ec712488c9cc
```

The tool creates a valid `horizon-mod.toml`, `Cargo.toml`, and fetches the matching SDK. The commit above is the public 26.3 fork revision inspected for this prototype; it is not asserted to be the exact build inside Voxel 0.17.1. For Voxel, the generated pin must be replaced with the exact Voxel engine build and its matching Mixins revision once that build identity is known.

Copy this directory's `src/lib.rs` into the generated project's `src/lib.rs`. Add `udp_socket = true` under the generated `[native]` table. Keep the generated `game`, `horizon` and `mixins` values.

## Build and validate

```sh
cargo horizon-mod check
cargo horizon-mod build
```

The output is `target/horizon-mod/plasmo_voice.hmod`. Install it only into a disposable test instance built from the same pinned Horizon revision. Native mods run with the user's permissions; review the source and dependencies before approving the install.

## Prototype status

- The source demonstrates a native mod entrypoint, HUD render hook and global pointer hit-test.
- It draws a visible Voice badge; a primary pointer press inside its bounds opens the panel and is consumed so it does not hit the game.
- F8 remains as a desktop diagnostic fallback.
- The panel uses Horizon's documented widget layer and mouse press/release hooks. Its microphone button currently toggles only a test state; it does not capture audio.
- The pointer path is implemented against Horizon's public API. Whether Voxel's iOS build translates touchscreen taps into the same pointer events still requires testing on the actual device.
- No audio capture, UDP handshake or Plasmo control-channel connection is started by this prototype yet.

The next integration step is to add the documented global pointer/touch event hook to hit-test the HUD badge, then connect the network and audio bridges. Do not claim Voxel compatibility until the generated package loads and the UI is tested on the actual Voxel 26.3 engine.
