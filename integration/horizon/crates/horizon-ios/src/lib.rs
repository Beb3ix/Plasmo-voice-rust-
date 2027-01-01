//! The iOS system calls Horizon makes (UIKit and GameController through objc2),
//! plus the iOS-only voice audio adapter backed by CoreAudio through CPAL.
use horizon_client_input::gamepad::{GlyphStyle, PadState};
use std::path::PathBuf;

#[derive(Debug)]
pub enum DocumentPickerResult { Selected(PathBuf), Cancelled, Failed(String) }

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
pub mod voice_audio;
#[cfg(target_os = "ios")]
pub mod voice_bridge;

pub fn prepare_voice_audio_session() -> Result<(), String> {
    #[cfg(target_os = "ios")]
    { return ios::prepare_voice_audio_session(); }
    #[cfg(not(target_os = "ios"))]
    { Ok(()) }
}
pub fn force_game_landscape(view_controller: Option<std::ptr::NonNull<std::ffi::c_void>>) {
    #[cfg(target_os = "ios")]
    ios::force_game_landscape(view_controller);
    #[cfg(not(target_os = "ios"))]
    let _ = view_controller;
}
pub fn open_url(url: &str) -> bool {
    #[cfg(target_os = "ios")]
    { return ios::open_url(url); }
    #[cfg(not(target_os = "ios"))]
    { let _ = url; false }
}
pub fn open_folder(path: &std::path::Path) -> bool {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut url = String::from("shareddocuments://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) { url.push(b as char); }
        else { url.push_str(&format!("%{b:02X}")); }
    }
    open_url(&url)
}
pub fn copy_text(text: &str) {
    #[cfg(target_os = "ios")]
    ios::copy_text(text);
    #[cfg(not(target_os = "ios"))]
    let _ = text;
}
pub fn pasted_text() -> Option<String> {
    #[cfg(target_os = "ios")]
    { return ios::pasted_text(); }
    #[cfg(not(target_os = "ios"))]
    { None }
}
pub fn haptic(strength: f32) {
    #[cfg(target_os = "ios")]
    ios::haptic(strength);
    #[cfg(not(target_os = "ios"))]
    let _ = strength;
}
pub fn alert(view_controller: Option<std::ptr::NonNull<std::ffi::c_void>>, title: &str, message: &str) {
    #[cfg(target_os = "ios")]
    ios::alert(view_controller, title, message);
    #[cfg(not(target_os = "ios"))]
    let _ = (view_controller, title, message);
}
pub fn safe_area_insets(view_controller: Option<std::ptr::NonNull<std::ffi::c_void>>) -> [f32; 4] {
    #[cfg(target_os = "ios")]
    { return ios::safe_area_insets(view_controller); }
    #[cfg(not(target_os = "ios"))]
    { let _ = view_controller; [0.0; 4] }
}
pub fn pick_hmod(view_controller: Option<std::ptr::NonNull<std::ffi::c_void>>) -> bool {
    #[cfg(target_os = "ios")]
    { return ios::pick_hmod(view_controller); }
    #[cfg(not(target_os = "ios"))]
    { let _ = view_controller; false }
}
pub fn take_document_picker_result() -> Option<DocumentPickerResult> {
    #[cfg(target_os = "ios")]
    { return ios::take_document_picker_result(); }
    #[cfg(not(target_os = "ios"))]
    { None }
}
pub fn controller() -> Option<(PadState, GlyphStyle)> {
    #[cfg(target_os = "ios")]
    { return ios::controller(); }
    #[cfg(not(target_os = "ios"))]
    { None }
}
