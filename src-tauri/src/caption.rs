//! 系统标题栏配色跟随应用主题。
//!
//! Windows 11 用 `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR` 直接给标题栏上色，
//! Windows 10 只支持深色/浅色，因此先设置 `DWMWA_USE_IMMERSIVE_DARK_MODE` 再尽力上色，
//! 不支持的属性会返回错误码，这里按尽力而为处理，不影响主题本身。

use tauri::Window;

/// 由前端在每次应用主题时调用，颜色取自当前主题变量，因此换配色会立即生效。
#[tauri::command]
pub fn set_window_caption(
    window: Window,
    caption: String,
    text: String,
    dark: bool,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        apply(&window, &caption, &text, dark);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (&window, caption, text, dark);
        Ok(())
    }
}

#[cfg(windows)]
fn apply(window: &Window, caption: &str, text: &str, dark: bool) {
    use windows_sys::Win32::{
        Foundation::HWND,
        Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE},
    };

    let Ok(handle) = window.hwnd() else {
        return;
    };
    // 无边框窗口（截图选区覆盖层、状态弹窗）没有系统标题栏，不需要上色。
    // 对透明的覆盖层窗口调 DwmSetWindowAttribute 会让它重绘时闪一帧白屏。
    if matches!(window.is_decorated(), Ok(false)) {
        return;
    }
    let hwnd = handle.0 as HWND;
    let immersive: i32 = i32::from(dark);
    unsafe {
        // 先让系统按深色/浅色决定按钮与默认文字，再尽力覆盖标题栏与文字颜色。
        set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &immersive);
        if let Some(color) = colorref(caption) {
            set(hwnd, DWMWA_CAPTION_COLOR, &color);
        }
        if let Some(color) = colorref(text) {
            set(hwnd, DWMWA_TEXT_COLOR, &color);
        }
    }
}

#[cfg(windows)]
unsafe fn set<T>(hwnd: windows_sys::Win32::Foundation::HWND, attribute: i32, value: &T) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            value as *const T as *const std::ffi::c_void,
            std::mem::size_of::<T>() as u32,
        );
    }
}

/// `#rrggbb` → Windows 的 COLORREF（0x00BBGGRR）。
#[cfg(windows)]
fn colorref(value: &str) -> Option<u32> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| u32::from_str_radix(&hex[range], 16).ok();
    Some(channel(0..2)? | (channel(2..4)? << 8) | (channel(4..6)? << 16))
}

#[cfg(all(test, windows))]
mod tests {
    use super::colorref;

    #[test]
    fn parses_hex_colors_into_colorref() {
        assert_eq!(colorref("#18161c"), Some(0x001c_1618));
        assert_eq!(colorref(" #f6EFFB "), Some(0x00fb_eff6));
        assert_eq!(colorref("#fff"), None);
        assert_eq!(colorref("18161c"), None);
        assert_eq!(colorref("#zzzzzz"), None);
    }
}
