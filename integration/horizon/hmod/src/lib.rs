//! Minimal Horizon native-mod prototype for the Plasmo Voice HUD.
//!
//! It validates the native mod entrypoint, HUD drawing and a touch-operable
//! diagnostic panel. It does not start audio capture or the Plasmo network yet.

use mod_api::client::widgets::{Button, Outcome, WidgetId, Widgets};
use mod_api::host::prelude::PayloadsClientHost;
use mod_api::{
    self, ClientHost, ClientTickPreEvent, ClientPacketEvent, Flow, GuiRenderPostEvent, Hooks, InputKeyEvent,
    KeyAction, MouseButtonPreEvent, PayloadId, RegistrationContext, Registrar,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent, ScreenRenderPostEvent, Text,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

const PANEL_ID: &str = "plasmo_voice";

struct VoicePanel {
    size: [f32; 2],
    widgets: Widgets,
    close: WidgetId,
}

impl VoicePanel {
    fn new(width: f32, height: f32, panel_top: f32) -> Self {
        let left = (width / 2.0 - 116.0).max(8.0);
        let mut widgets = Widgets::new();
        let close = widgets.add_button(Button::new(
            [left + 72.0, panel_top + 138.0, 88.0, 20.0],
            Text::literal("Close"),
        ));
        Self { size: [width, height], widgets, close }
    }
}

#[derive(Default)]
struct PlasmoVoiceMod {
    panel: Mutex<Option<VoicePanel>>,
    close_requested: AtomicBool,
    hud_button_rect: Mutex<[f32; 4]>,
    udp_socket: Mutex<Option<std::sync::Arc<dyn mod_api::UdpDatagramSocket>>>,
    udp_error: Mutex<Option<String>>,
    udp_datagrams_received: AtomicUsize,
    custom_payloads_received: AtomicUsize,
    plasmo_payloads_received: AtomicUsize,
}

impl PlasmoVoiceMod {
    fn handle_outcome(&self, outcome: Outcome, panel: &VoicePanel) {
        match outcome {
            Outcome::Pressed(id) if id == panel.close => {
                self.close_requested.store(true, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

#[mod_api::horizon_mod]
impl Hooks for PlasmoVoiceMod {
    /// Register the original Paper-compatible Plasmo Voice play channel as raw payload.
    /// Control messages are still observed by client_packet until the portable
    /// handshake handler is integrated; no payload bytes are consumed here.
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        let channel = PayloadId("plasmo:voice/v2".to_owned());
        registrar
            .payload_handlers()
            .registrar("2.2.1")
            .play_raw(channel, None);
    }

    /// Draw the prototype Voice badge after the normal game GUI.
    fn gui_render_post(&self, host: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
        if !host.playing() || event.gui_hidden {
            *self.hud_button_rect.lock().unwrap() = [0.0; 4];
            return;
        }

        let [width, _height] = event.batch.size();
        let x = (width - 112.0).max(8.0);
        let y = 12.0;
        *self.hud_button_rect.lock().unwrap() = [x, y, 104.0, 24.0];
        event.batch.fill([x, y, 104.0, 24.0], 0xD91A2030);
        event.batch.fill([x, y, 3.0, 24.0], 0xFF65D7A0);
        event.batch.text("VOICE", [x + 12.0, y + 5.0], 0xFFFFFFFF, true);
        event.batch.text("TAP", [x + 70.0, y + 6.0], 0xFFB8C4D8, false);
    }

    /// Open the panel when the HUD badge is tapped/clicked. Horizon reports
    /// pointer presses through this hook; touch-to-pointer translation is
    /// validated separately on the target iOS build.
    fn mouse_button_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut MouseButtonPreEvent,
    ) -> Flow {
        if !event.pressed || event.button != 0 || !host.playing() {
            return Flow::Continue;
        }

        let [x, y] = host.cursor();
        let [left, top, width, height] = *self.hud_button_rect.lock().unwrap();
        if (left..=left + width).contains(&x) && (top..=top + height).contains(&y) {
            *self.panel.lock().unwrap() = None;
            host.mod_screen_open(PANEL_ID);
            return Flow::Cancel;
        }
        Flow::Continue
    }

    /// Desktop keyboard fallback for the same panel.
    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && event.key == "key.keyboard.f8" && host.playing() {
            *self.panel.lock().unwrap() = None;
            host.mod_screen_open(PANEL_ID);
        }
    }

    /// Observe incoming play-phase custom payloads without retaining their contents.
    fn client_packet(&self, _: &mut dyn ClientHost, event: &mut ClientPacketEvent<'_>) {
        if let Some(payload) = event.packet.custom_payload.as_ref() {
            self.custom_payloads_received.fetch_add(1, Ordering::Relaxed);
            if payload.channel.as_str() == "plasmo:voice/v2" {
                self.plasmo_payloads_received.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        if self.close_requested.swap(false, Ordering::Relaxed) {
            host.mod_screen_close(PANEL_ID);
        }

        // Do not allocate a voice socket in menus or before the server finishes
        // payload configuration. The host reports None in those states.
        if host.server_connection_type().is_none() {
            let _ = self.udp_socket.lock().unwrap().take();
            *self.udp_error.lock().unwrap() = None;
            return;
        }

        // A socket closed by the old connection must not be reused after reconnect.
        let socket_closed = self
            .udp_socket
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|socket| socket.is_closed());
        if socket_closed {
            let _ = self.udp_socket.lock().unwrap().take();
            *self.udp_error.lock().unwrap() = None;
        }

        // Open at most one mod-scoped socket for the active server connection.
        let needs_socket = self.udp_socket.lock().unwrap().is_none()
            && self.udp_error.lock().unwrap().is_none();
        if needs_socket {
            match host.open_udp_socket() {
                Ok(socket) => *self.udp_socket.lock().unwrap() = Some(socket),
                Err(error) => *self.udp_error.lock().unwrap() = Some(format!("{error:?}")),
            }
        }

        // Drain the Horizon socket every client tick. Keep only bounded diagnostic
        // metadata; never retain or log raw voice datagrams.
        if let Some(socket) = self.udp_socket.lock().unwrap().as_ref() {
            let datagrams = socket.poll();
            if !datagrams.is_empty() {
                self.udp_datagrams_received.fetch_add(datagrams.len(), Ordering::Relaxed);
            }
        }
    }

    /// The screen controls use Horizon's widget layer, so mouse and touch
    /// presses follow the same UI path.
    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(PANEL_ID) {
            return;
        }

        let [width, height] = event.draw.size();
        let panel_left = (width / 2.0 - 116.0).max(8.0);
        let panel_top = (height / 2.0 - 78.0).max(8.0);

        event.draw.fill([0.0, 0.0, width, height], 0x70000000);
        event.draw.fill([panel_left, panel_top, 232.0, 164.0], 0xF0182030);
        event.draw.fill([panel_left, panel_top, 232.0, 3.0], 0xFF65D7A0);
        event.draw.text("PLASMO VOICE", [panel_left + 14.0, panel_top + 14.0], 0xFFFFFFFF, true);
        event.draw.text(
            "Native HMOD integration test",
            [panel_left + 14.0, panel_top + 36.0],
            0xFFB8C4D8,
            false,
        );

        let mut panel = self.panel.lock().unwrap();
        if panel.as_ref().map_or(true, |current| current.size != [width, height]) {
            *panel = Some(VoicePanel::new(width, height, panel_top));
        }
        let panel = panel.as_mut().expect("panel was initialized");
        event.draw.text(
            "Microphone: unavailable (SDK backend missing)",
            [panel_left + 14.0, panel_top + 62.0],
            0xFFFFC080,
            false,
        );
        let udp_status = if host.server_connection_type().is_none() {
            "UDP: waiting for server connection".to_owned()
        } else if let Some(socket) = self.udp_socket.lock().unwrap().as_ref() {
            format!("UDP ready: {}", socket.local_addr())
        } else if let Some(error) = self.udp_error.lock().unwrap().as_ref() {
            format!("UDP unavailable: {error}")
        } else {
            "UDP: opening...".to_owned()
        };
        event.draw.text(&udp_status, [panel_left + 14.0, panel_top + 78.0], 0xFFB8C4D8, false);
        let plasmo_payloads = self.plasmo_payloads_received.load(Ordering::Relaxed);
        event.draw.text(
            &format!("Plasmo channel packets: {plasmo_payloads}"),
            [panel_left + 14.0, panel_top + 126.0],
            0xFFB8C4D8,
            false,
        );
        let payloads = self.custom_payloads_received.load(Ordering::Relaxed);
        event.draw.text(
            &format!("Play custom payloads: {payloads}"),
            [panel_left + 14.0, panel_top + 110.0],
            0xFFB8C4D8,
            false,
        );
        let received = self.udp_datagrams_received.load(Ordering::Relaxed);
        event.draw.text(
            &format!("UDP received: {received} datagrams"),
            [panel_left + 14.0, panel_top + 94.0],
            0xFFB8C4D8,
            false,
        );
        let _ = panel.widgets.draw(&mut *event.draw, host, event.screen.mouse);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(PANEL_ID) {
            return Flow::Continue;
        }

        let (at, button, modifiers) = (event.screen.mouse, event.button, event.modifiers);
        let mut panel = self.panel.lock().unwrap();
        let Some(panel) = panel.as_mut() else {
            return Flow::Continue;
        };
        let outcome = panel.widgets.mouse_pressed(host, at, button, modifiers);
        self.handle_outcome(outcome, panel);
        if outcome.handled() { Flow::Cancel } else { Flow::Continue }
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(PANEL_ID) {
            return Flow::Continue;
        }
        let mut panel = self.panel.lock().unwrap();
        let Some(panel) = panel.as_mut() else {
            return Flow::Continue;
        };
        let outcome = panel.widgets.mouse_released(event.button);
        self.handle_outcome(outcome, panel);
        if outcome.handled() { Flow::Cancel } else { Flow::Continue }
    }
}
