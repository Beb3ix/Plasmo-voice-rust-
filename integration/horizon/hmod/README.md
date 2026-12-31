# Plasmo Voice HMOD prototype

This is the first Horizon-native mod adapter prototype. It is deliberately separate from the portable workspace: Horizon's `mod_api` SDK is pinned to a particular game build and is fetched by `cargo horizon-mod`.

## Why this is a native-mod prototype

The HUD and input hooks are implemented as a native Horizon mod. The published signed SDK at `b7fad5b4222906033b3a3621924169e9256b1eee` confirms a mod-scoped UDP socket API and a PCM output-stream API. Its microphone-capture API is present but explicitly reports that the capture backend is not implemented yet. These capabilities must still be compared with the exact 26.3 SDK embedded in Voxel before claiming Voxel compatibility.

## Generate the exact build pin

Do not hand-write the `[native]` Horizon and Mixins commit pins. They must match the game build installed by the target launcher. From a machine with Rust and the Horizon mod tool:

```sh
cargo install --locked --git https://github.com/Cha0sCollective/Horizon cargo-horizon-mod
cargo horizon-mod new plasmo_voice --template native --horizon ae632edf48f6cae3ba52a5c81523ec712488c9cc
```

The tool creates a valid `horizon-mod.toml`, `Cargo.toml`, and fetches the matching SDK. The commit above is the public 26.3 fork revision inspected for this UI prototype; it is not asserted to be the exact build inside Voxel 0.17.1. For Voxel, the generated pin must be replaced with the exact Voxel engine build and its matching Mixins revision once that build identity is known.

Copy this directory's `src/lib.rs` into the generated project's `src/lib.rs`. Keep the generated `game`, `horizon` and `mixins` values. The build workflow enables the documented `[native] udp_socket = true` permission for the signed SDK used by this prototype. This does not prove that Voxel's embedded SDK has the same capability.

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
- The panel uses Horizon's documented widget layer and mouse press/release hooks. It explicitly reports microphone capture as unavailable instead of presenting a nonfunctional test toggle; the published SDK has no capture backend.
- `Hooks::register` declares `plasmo:voice/v2` as a vanilla-compatible raw play channel. The mod has not yet added a client payload handler or control-packet handshake.
- The read-only `client_packet` hook counts incoming `plasmo:voice/v2` packets without retaining or decoding their bytes.
- The pointer path is implemented against Horizon's public API. Whether Voxel's iOS build translates touchscreen taps into the same pointer events still requires testing on the actual device.
- The mod opens the Horizon UDP socket only for an active server connection and drains its non-blocking receive queue on client ticks; the panel reports the number of received datagrams. It does not yet send Plasmo probes, validate datagram secrets, or run the Plasmo UDP handshake.
- No audio capture or Plasmo control-channel connection is started by this prototype yet.

The next integration step is to connect the portable Plasmo UDP runtime to Horizon's `UdpSocketRef`, then route decoded PCM into `AudioStreamRef`. Microphone capture needs a backend or another approved capture path. Do not claim Voxel compatibility until the generated package loads and the UI is tested on the actual Voxel 26.3 engine.


The read-only `client_packet` hook counts decoded play-phase custom payloads and separately counts `plasmo:voice/v2` matches. It does not retain or log payload bytes, decode control packets, or observe configuration/network-thread packets.

The diagnostic UDP socket is opened only while the host reports an active server connection. It is dropped on disconnect or socket closure and recreated for a later connection. This is only a transport-capability test: no Plasmo UDP probe, secret validation, audio transmission or playback is implemented.
