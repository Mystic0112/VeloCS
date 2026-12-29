use std::io;

use csclient_steam::registry::is_missing;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::ComponentHandle;
use tracing::warn;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Input::KeyboardAndMouse::ReleaseCapture,
            WindowsAndMessaging::{
                GWL_STYLE, GetForegroundWindow, GetWindowLongW, GetWindowThreadProcessId,
                HTCAPTION, PostMessageW, SetForegroundWindow, SetWindowLongW, WM_NCLBUTTONDOWN,
                WS_MAXIMIZEBOX, WS_THICKFRAME,
            },
        },
    },
    core::PWSTR,
};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use crate::ui::{MainWindow, Theme, WindowChrome};

const FONTS_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";

pub fn connect(ui: &MainWindow) {
    ui.global::<Theme>().set_font(preferred_font().into());

    let chrome = ui.global::<WindowChrome>();
    let weak = ui.as_weak();
    chrome.on_drag(move || {
        if let Some(ui) = weak.upgrade() {
            start_drag(ui.window());
        }
    });
    let weak = ui.as_weak();
    chrome.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let weak = ui.as_weak();
    chrome.on_close(move || {
        if let Some(ui) = weak.upgrade() {
            let _ = ui.hide();
        }
        let _ = slint::quit_event_loop();
    });
}

fn preferred_font() -> &'static str {
    if has_font(LOCAL_MACHINE, "Inter") || has_font(CURRENT_USER, "Inter") {
        "Inter"
    } else {
        "Segoe UI"
    }
}

fn has_font(root: &Key, family: &str) -> bool {
    let result = (|| -> io::Result<bool> {
        let key = root.open(FONTS_KEY)?;
        let values = key.values()?;
        let needle = family.to_ascii_lowercase();
        Ok(values.into_iter().any(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            lower == needle
                || lower.starts_with(&format!("{needle} "))
                || lower.starts_with(&format!("{needle}("))
        }))
    })();
    match result {
        Ok(found) => found,
        Err(error) if is_missing(&error) => false,
        Err(error) => {
            warn!(%error, "falha ao consultar fontes instaladas");
            false
        }
    }
}

pub fn disable_resize(window: &slint::Window) {
    let handle = window.window_handle();
    if let Ok(RawWindowHandle::Win32(h)) = handle.window_handle().map(|h| h.as_raw()) {
        let hwnd = HWND(h.hwnd.get() as *mut _);
        // SAFETY: o handle pertence à janela viva emprestada por `window`.
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_STYLE);
            let next = style & !(WS_THICKFRAME.0 as i32 | WS_MAXIMIZEBOX.0 as i32);
            SetWindowLongW(hwnd, GWL_STYLE, next);
        }
    }
}

pub fn start_drag(window: &slint::Window) {
    let handle = window.window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => {
            let hwnd = HWND(h.hwnd.get() as *mut _);
            if let Err(e) = request_drag(
                hwnd,
                // SAFETY: libera a captura da thread da janela.
                || unsafe { ReleaseCapture() },
                // SAFETY: o handle pertence à janela viva emprestada por `window`.
                |hwnd, message, wparam, lparam| unsafe {
                    PostMessageW(Some(hwnd), message, wparam, lparam)
                },
            ) {
                warn!("falha ao arrastar a janela: {e}");
            }
        }
        Ok(_) => {}
        Err(e) => warn!("janela sem handle nativo: {e}"),
    }
}

fn request_drag(
    hwnd: HWND,
    release: impl FnOnce() -> windows::core::Result<()>,
    post: impl FnOnce(HWND, u32, WPARAM, LPARAM) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    let _ = release();
    post(
        hwnd,
        WM_NCLBUTTONDOWN,
        WPARAM(HTCAPTION as usize),
        LPARAM(0),
    )
}

#[cfg(test)]
#[test]
fn releases_capture_before_posting_caption_drag() {
    let released = std::cell::Cell::new(false);
    let hwnd = HWND::default();
    request_drag(
        hwnd,
        || {
            released.set(true);
            Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult(),
            ))
        },
        |target, message, wparam, lparam| {
            assert!(released.get());
            assert_eq!(target, hwnd);
            assert_eq!(message, WM_NCLBUTTONDOWN);
            assert_eq!(wparam.0, HTCAPTION as usize);
            assert_eq!(lparam.0, 0);
            Ok(())
        },
    )
    .unwrap();
}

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

/// Nome do executável da janela em primeiro plano; `None` se o Windows não informar.
pub fn foreground_exe() -> Option<String> {
    let mut pid = 0;
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: os ponteiros apontam para variáveis locais vivas durante as chamadas, `len` é o
    // tamanho real do buffer e o handle aberto aqui é fechado aqui.
    let queried = unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let queried = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        queried
    };
    queried.ok()?;
    let path = String::from_utf16_lossy(&buffer[..len as usize]);
    path.rsplit('\\').next().map(str::to_ascii_lowercase)
}
