# Launcher integration contract

## Product boundary

Plasmo Voice Rust is a launcher-independent client library. It must not depend on Horizon, Voxel, UIKit, SwiftUI, egui, or any single launcher's internal game types. The protocol and audio runtime are shared; each launcher provides a thin host adapter and a native UI.

The intended integrations are:

| Host | Runtime | Voice UI |
|---|---|---|
| Horizon desktop | Shared Rust SDK + desktop audio/input adapter | Desktop settings and in-game panel |
| Horizon iOS | Shared Rust SDK + iOS audio/input adapter | In-game Voice button and touch panel |
| Voxel iOS | Shared Rust SDK + Voxel audio/input adapter | In-game Voice button and touch panel |
| Other launchers | Shared Rust SDK + host adapter | Host-native Voice UI |

A launcher adapter is integration code, not a fork of the protocol implementation.

## Public dependency

Launcher integrations should depend on plasmo-voice-sdk:

- protocol, session, udp, audio and runtime re-export the shared implementation.
- VoiceSettings is the platform-neutral settings model. The host owns persistence and device discovery.
- VoiceUiState is the complete display model for a Voice panel.
- VoiceUiAction is the event contract emitted by a desktop or mobile UI.
- AudioDevice represents host-discovered devices without depending on a particular audio library.

The existing horizon-voice-* crate names are historical package names. They do not indicate a Horizon-only dependency or runtime restriction. New launcher integrations should use the plasmo-voice-sdk facade rather than depending on those crates individually.

## Required mobile UI

Both Horizon iOS and Voxel iOS must expose a visible in-game Voice button while connected to a multiplayer server. The button opens a touch-friendly panel containing:

- connection state and error/status feedback;
- microphone mute/unmute;
- voice enable/disable;
- deafen/undeafen;
- push-to-talk hold control (touch-and-hold; do not require a physical keyboard);
- microphone and output device/route information where iOS exposes it;
- microphone and output volume;
- activation distance;
- nearby/active player list with per-player mute and volume;
- permission state and a clear path to request microphone permission.

The mobile button must not be a launcher-home-screen-only shortcut: it must be reachable from the Minecraft game HUD. The host decides its safe-area placement, touch target size and overlay lifecycle. It must not block core game controls or remain stuck open after disconnect.

## Required desktop UI

The desktop host must expose Voice settings and an in-game control surface:

- input and output device selection;
- microphone/output gain;
- microphone mute and global deafen;
- Push-to-Talk key binding and live key state;
- voice enable/disable;
- activation distance;
- per-player mute and volume;
- connection state and actionable errors.

Desktop settings must use the same VoiceSettings model as mobile. Platform-only controls such as keyboard binding may be ignored on mobile; mobile must provide a touch PTT control instead.

## Adapter responsibilities

Each host adapter implements the following boundary:

1. Minecraft control channel: register and receive plasmo:voice/v2; forward payloads to VoiceRuntime; send returned control payloads.
2. UDP lifecycle: create/poll UdpVoiceTransport on a network worker; pass events into VoiceRuntime; handle timeout and reconnect.
3. Audio capture: obtain microphone permission, capture PCM, and feed bounded chunks to VoiceCapturePipeline outside the real-time callback.
4. Audio output: schedule 20 ms playout and feed PCM into the host's mixer/spatial audio system.
5. World bridge: resolve Plasmo source/player identifiers to host player/entity positions and listener orientation.
6. Input: translate keyboard PTT on desktop and touch-and-hold PTT on mobile into VoiceTransmitGate.
7. UI: render VoiceUiState, dispatch VoiceUiAction, and apply changes to the shared runtime/settings.
8. Lifecycle: handle disconnect, reconnect, app backgrounding, audio interruptions, route changes and permission revocation.

Do not implement a second Plasmo Voice handshake, encryption layer, UDP parser or jitter buffer in an adapter.

## Platform notes

- iOS audio capture/output and microphone permission are owned by the iOS host adapter. Do not put UIKit or AVAudioSession into the portable SDK.
- Desktop device enumeration and keyboard events are owned by the desktop host adapter. Do not put CPAL device handles or OS key codes into the portable UI model.
- Voxel and Horizon can have different UI implementations while consuming the same VoiceUiState, VoiceUiAction, VoiceSettings and runtime APIs.
- The SDK must remain usable by a host that has no Horizon-specific code or dependencies.

## Acceptance matrix

- [ ] Portable SDK builds for desktop and iOS Rust targets.
- [ ] Horizon desktop uses the shared SDK and has working device/settings/PTT controls.
- [ ] Horizon iOS displays an in-game Voice button and touch panel.
- [ ] Voxel iOS displays an in-game Voice button and touch panel.
- [ ] A second launcher can integrate the SDK without importing Horizon crates.
- [ ] Both directions of voice work between two clients on an unmodified Paper + Plasmo Voice server.
- [ ] Device changes, mute, deafen, player mute, PTT, disconnect and reconnect work on each host.
- [ ] Physical iOS devices validate permission, microphone capture, speaker playback, route changes and app interruptions.

A portable SDK test run does not prove these host-level acceptance criteria. Mark each item complete only after an actual host build and runtime test.
