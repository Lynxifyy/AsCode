//! Clipboard access that also works on Android.
//!
//! egui reaches the clipboard through `egui-winit`'s `arboard` backend, which is
//! a desktop-only crate: on Android `ctx.copy_text` and Ctrl+V do nothing, so a
//! "paste your token" field silently swallows every paste. Reading and writing
//! through the activity's `ClipboardManager` fixes that, and the desktop path
//! uses `arboard` directly so the same buttons work in both places.

/// Text currently on the clipboard, if any.
pub fn read() -> Option<String> {
    platform_read()
}

/// Put `text` on the clipboard.
pub fn write(text: &str) {
    platform_write(text);
}

#[cfg(not(target_os = "android"))]
fn platform_read() -> Option<String> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    clipboard.get_text().ok().filter(|text| !text.is_empty())
}

#[cfg(not(target_os = "android"))]
fn platform_write(text: &str) {
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        let _ = clipboard.set_text(text.to_owned());
    }
}

#[cfg(target_os = "android")]
fn platform_read() -> Option<String> {
    crate::android_clipboard::read()
}

#[cfg(target_os = "android")]
fn platform_write(text: &str) {
    crate::android_clipboard::write(text);
}
