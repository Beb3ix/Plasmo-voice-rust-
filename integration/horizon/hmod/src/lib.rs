//! Minimal Horizon native-mod prototype for the Plasmo Voice HUD.
//!
//! This only validates the native mod entrypoint and rendering surface. It
//! intentionally does not open audio devices or network sockets yet.

use mod_api::{self, ClientHost, GuiRenderPostEvent, Hooks, InputKeyEvent, KeyAction};

const PANEL_ID: &str = "plasmo_voice";

#[derive(Default)]
struct PlasmoVoiceMod;

#[mod_api::horizon_mod]
impl Hooks for PlasmoVoiceMod {
    /// Draw a visible prototype badge after the normal game GUI.
    fn gui_render_post(&self, host: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
        // Keep the HUD affordance visible only while a world is active.
        if !host.playing() || event.gui_hidden {
            return;
        }

        let [width, _height] = event.batch.size();
        let x = (width - 112.0).max(8.0);
        let y = 12.0;

        event.batch.fill([x, y, 104.0, 24.0], 0xD91A2030);
        event.batch.fill([x, y, 3.0, 24.0], 0xFF65D7A0);
        event.batch.text("VOICE", [x + 12.0, y + 5.0], 0xFFFFFFFF, true);
        event.batch.text("F8: panel", [x + 52.0, y + 6.0], 0xFFB8C4D8, false);
    }

    /// Diagnostic fallback opener. The final mobile build will open the same
    /// panel from a touch hit-test on the HUD affordance.
    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && event.key == "key.keyboard.f8" && host.playing() {
            host.mod_screen_open(PANEL_ID);
        }
    }
}
