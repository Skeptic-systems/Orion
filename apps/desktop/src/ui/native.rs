//! What GPUI leaves to the operating system.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The window's Win32 handle, or 0 elsewhere.
pub fn handle(window: &Window) -> isize {
    match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

#[cfg(windows)]
pub fn is_minimized(handle: isize) -> bool {
    use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::IsIconic};
    handle != 0 && unsafe { IsIconic(HWND(handle as _)) }.as_bool()
}

#[cfg(not(windows))]
pub fn is_minimized(_: isize) -> bool {
    false
}

/// Makes the frameless window stay above all others, with rounded corners.
#[cfg(windows)]
pub fn float(handle: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    if handle == 0 {
        return;
    }
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    let round = DWMWCP_ROUND;
    unsafe {
        let _ = SetWindowPos(HWND(handle as _), Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        // Windows 10 has no such corners and refuses, which is fine.
        DwmSetWindowAttribute(
            handle as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const round).cast(),
            size_of_val(&round) as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn float(_: isize) {}

/// The four-way arrow over the strip that moves the frameless window: GPUI has
/// no such cursor on Windows and shows the plain arrow instead.
#[cfg(windows)]
pub fn move_cursor(handle: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        HTCAPTION, IDC_SIZEALL, LoadCursorW, SetCursor, WM_SETCURSOR,
    };

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        // The low word says what part of the window the pointer is on.
        if message == WM_SETCURSOR
            && lparam.0 as u32 & 0xffff == HTCAPTION
            && let Ok(cursor) = unsafe { LoadCursorW(None, IDC_SIZEALL) }
        {
            unsafe { SetCursor(Some(cursor)) };
            return LRESULT(1);
        }
        unsafe { DefSubclassProc(window, message, wparam, lparam) }
    }

    if handle != 0
        && !unsafe { SetWindowSubclass(HWND(handle as _), Some(procedure), 1, 0) }.as_bool()
    {
        log::warn!("the move cursor could not be set up");
    }
}

#[cfg(not(windows))]
pub fn move_cursor(_: isize) {}

/// Shows the system's menu at `at`, in physical pixels from the window's
/// corner, and waits for a choice. An empty label is a line between items.
#[cfg(windows)]
pub fn menu(handle: isize, at: (i32, i32), labels: &[&str]) -> Option<usize> {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, MF_SEPARATOR, MF_STRING, SetForegroundWindow,
        TPM_RETURNCMD, TrackPopupMenu,
    };
    use windows::core::HSTRING;
    let window = HWND(handle as _);
    let mut at = POINT { x: at.0, y: at.1 };
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (index, label) in labels.iter().enumerate() {
            let kind = if label.is_empty() {
                MF_SEPARATOR
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(menu, kind, index + 1, &HSTRING::from(*label));
        }
        let _ = ClientToScreen(window, &mut at);
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD, at.x, at.y, None, window, None);
        let _ = DestroyMenu(menu);
        usize::try_from(chosen.0).ok()?.checked_sub(1)
    }
}

#[cfg(not(windows))]
pub fn menu(_: isize, _: (i32, i32), _: &[&str]) -> Option<usize> {
    None
}
