use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::warn;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        },
    },
    core::PWSTR,
};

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
