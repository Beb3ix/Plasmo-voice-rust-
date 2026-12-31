# Voxel iOS integration plan (.hmod)

## Scope and evidence

This document records an integration route based on the user's static inspection notes for Voxel iOS 0.17.1. The notes report:

- Voxel contains separate Rust/Metal game engines for Minecraft 26.3 and 1.12.2.
- The 26.3 engine contains Horizon-related Rust crate path strings and uses a Rust/wgpu/Metal stack.
- The application imports `.hmod` packages and includes Horizon Mod API 0.2 mods.
- The app bundle contains `horizon-client` and `VoxelLauncherKit`.
- The game engine has CPAL among its audio dependencies.

These are static-analysis observations, not proof that every symbol, runtime hook, audio route or mod capability is publicly callable. This plan deliberately does not assume undocumented ABI details.

## Preferred integration route

Treat Voxel as a host for a normal Horizon-compatible `.hmod` package, rather than trying to modify or replace VoxelLauncherKit or either proprietary engine binary.

The intended packaging path is:

1. Build the portable Plasmo Voice Rust core for the target iOS architecture and the engine's supported Rust/FFI boundary.
2. Build a thin Horizon Mod API 0.2 adapter for Minecraft 26.3.
3. Package the adapter and its runtime assets as a `.hmod` using the documented/public mod manifest and entrypoint format.
4. Import the package through Voxel's supported mod-import flow.
5. Verify that the mod is loaded by the 26.3 engine and can register its HUD overlay, lifecycle callbacks, network channel and audio hooks.
6. Only after the 26.3 path is proven, evaluate a separate compatibility build for the 1.12.2 engine. Do not claim 1.12.2 support from the presence of a second engine alone.

The package must not depend on Voxel's private Swift classes, private HTTP API, account database, launcher UI or undocumented symbols.

## Layering

```text
Voxel iOS app
  VoxelLauncherKit (unmodified host)
    .hmod import / enable
      Horizon Mod API 0.2 (host-provided mod boundary)
        Plasmo Voice HMOD adapter
          plasmo-voice-sdk
            protocol + session + UDP + Opus/audio + runtime
          iOS host audio bridge
            microphone permission / capture / playback route
          in-game Voice HUD
            button + touch panel + player list
```

The SDK remains launcher-independent. The HMOD adapter is a host-specific integration layer and must not be moved into the portable core.

## Required in-game UI

On iOS, the mod should create a visible Voice button in the Minecraft HUD while connected to a multiplayer server. Pressing it opens a touch-friendly panel with:

- connection state and clear error feedback;
- microphone mute and voice enable/disable;
- global deafen;
- press-and-hold touch Push-to-Talk;
- active/nearby player list, per-player mute and volume;
- microphone/output route information where the host exposes it;
- input/output gain and activation distance;
- microphone permission status.

The HUD must close or reset safely on world change, disconnect, mod unload and app backgrounding. Touch controls must respect safe areas and not obstruct core gameplay controls.

## Host capabilities that must be confirmed

Before implementing against the HMOD API, obtain the official/public API 0.2 definitions or a minimal known-working example mod. Confirm:

- mod manifest fields and package layout;
- Rust/native module entrypoint and supported target triples;
- lifecycle callbacks (load, tick, world join/leave, unload);
- HUD overlay/widget registration and input/touch event callbacks;
- access to Minecraft TCP plugin messages / custom payload channels;
- ability to open an authenticated UDP socket or use a host network abstraction;
- audio capture and playback API, or permission to use the platform audio bridge;
- entity/player identifiers and world positions for spatial audio;
- asset and dynamic-library loading rules for `.hmod`.

Do not infer a callable API from strings found in a stripped binary. If a capability is not part of the documented mod API, keep it as an explicit integration blocker and ask the host developer for a supported extension point.

## Audio integration

The SDK's audio pipeline should own Opus framing, jitter buffering, source routing and Plasmo Voice packet handling. The Voxel/Horizon adapter should only bridge host PCM and lifecycle:

- capture microphone PCM outside the real-time audio callback and pass bounded chunks to the SDK;
- receive decoded PCM frames and schedule them into the host mixer or supported iOS audio output path;
- handle sample-rate/channel conversion at the adapter boundary;
- propagate interruption, route change, permission revocation and background/foreground events;
- never block the render thread or real-time audio callback on network I/O.

The reported presence of CPAL in the engine is not proof that the mod can access its audio stream or share its device handles. Prefer a documented audio hook. If none exists, ask for a supported audio extension API rather than attempting to attach to private internals.

## Networking integration

The adapter must bridge the Minecraft control channel and the UDP transport expected by the existing SDK. It must not implement a second Plasmo Voice protocol stack.

Confirm that the mod API permits:
- registering the `plasmo:voice/v2` control channel;
- sending and receiving binary payloads;
- opening UDP sockets to the server-announced endpoint;
- delivering connection/disconnect and app lifecycle events.

The earlier public 26.3 fork revision inspected for the first UI prototype did not establish a mod-facing UDP socket or audio API. A later published signed SDK (`b7fad5b4222906033b3a3621924169e9256b1eee`) does expose `ClientHost::open_udp_socket` and `ClientHost::open_audio_stream`; its microphone capture method is present but explicitly has no capture backend yet. The current HMOD test is pinned to that published SDK so it can be compiled, but this does not establish that Voxel 0.17.1 embeds the same Horizon/Mixins revisions. Confirm Voxel's exact SDK before claiming device compatibility. If Voxel's sandbox restricts UDP or plugin messages, the HMOD integration cannot be completed solely inside the mod without an approved host extension.

## Security and privacy boundaries

- Do not use Voxel's social API or Microsoft OAuth tokens for voice authentication.
- Do not inspect, extract or reuse private account/session storage.
- Request microphone permission through the supported iOS permission path and explain why it is needed.
- Do not add HTTP dependencies on Voxel's social backend.
- Validate server-provided endpoints and packet sizes using the existing protocol/transport code.
- Keep voice secrets out of logs and Debug output.

## Compatibility matrix

| Target | Intended delivery | Status |
|---|---|---|
| Horizon desktop | SDK + desktop host adapter | Planned |
| Horizon iOS | SDK + Horizon HMOD/iOS adapter + in-game HUD | Planned |
| Voxel iOS 26.3 | SDK + Horizon Mod API 0.2 HMOD adapter + in-game HUD | Candidate route; API hooks unverified |
| Voxel iOS 1.12.2 | Separate compatibility assessment | Not claimed |
| Other compatible launchers | SDK + launcher-specific adapter | Supported by architecture, not yet individually tested |

## Acceptance criteria for Voxel 26.3

- [ ] Public HMOD manifest and entrypoint are confirmed.
- [ ] A minimal test HMOD loads in Voxel 0.17.1 on the 26.3 engine.
- [ ] The HMOD can register and display an in-game HUD button.
- [ ] Touch events reach the HMOD and drive VoiceUiAction.
- [ ] Microphone permission and PCM capture work on a physical iOS device.
- [ ] Decoded voice reaches the game's spatial audio mixer/output.
- [ ] Plasmo Voice control payloads and UDP traffic work against an unmodified Paper + Plasmo Voice server.
- [ ] Disconnect/reconnect, backgrounding and audio interruptions recover cleanly.
- [ ] Two-way voice is verified with another client.

A successful SDK CI run is not evidence that these host-level criteria pass.

## Current implementation snapshot

The repository now contains `integration/horizon/hmod/src/lib.rs`, a native-mod UI prototype using the 26.3 public mod API surface:

- `gui_render_post` paints the Voice badge in the top-right HUD area.
- `mouse_button_pre` hit-tests the badge rectangle using the host cursor and opens the mod screen on a primary pointer press.
- `screen_render_post` draws a diagnostic Voice panel with Horizon's widget API.
- Screen mouse press/release hooks route input to the widgets; the close action is applied on the next client tick.
- F8 is retained as a desktop fallback.

The microphone button only toggles a test flag. It does not start capture or transmit voice. Pointer-to-touch translation on Voxel iOS is not yet device-verified.

A manual/push-triggered workflow, `.github/workflows/hmod-prototype.yml`, generates a native mod against a public Horizon 26.3 fork revision, runs `cargo horizon-mod check`, builds the `.hmod` and uploads it as an Actions artifact. This validates the public fork API only; it does not prove compatibility with Voxel's exact embedded engine revision.

The next blockers are the exact Voxel Horizon/Mixins build pins and proof of a mod-facing UDP socket plus audio capture/playback API in that exact SDK. The public fork sources reviewed so far do not establish those two capabilities. Do not add an undocumented manifest permission or claim full voice networking until this is resolved.
