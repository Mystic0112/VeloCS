use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::warn;
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::SetForegroundWindow};

pub fn bring_to_front(window: &slint::Window) {
    window.set_minimized(false);
    let handle = window.window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => {
            let hwnd = HWND(h.hwnd.get() as *mut _);
            // SAFETY: o handle pertence à janela viva emprestada por `window`.
            if !unsafe { SetForegroundWindow(hwnd) }.as_bool() {
                warn!("o Windows não permitiu trazer a janela para a frente");
            }
        }
        Ok(_) => {}
        Err(e) => warn!("janela sem handle nativo: {e}"),
    }
}
