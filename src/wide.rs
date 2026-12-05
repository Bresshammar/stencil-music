//! Shared UTF-16 helpers for the window and the player.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW;

pub fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn wide_raw(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

pub fn message_box(owner: isize, text: &str, kind: u32) {
    let text = wide_nul(text);
    let title = wide_nul("stencil-music");
    unsafe { MessageBoxW(owner as HWND, text.as_ptr(), title.as_ptr(), kind) };
}
