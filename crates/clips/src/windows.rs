use std::{os::windows::ffi::OsStrExt, path::Path, sync::mpsc, thread};

use anyhow::{Result, ensure};
use windows::{
    Win32::{
        Foundation::ERROR_HOTKEY_ALREADY_REGISTERED,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            Threading::GetCurrentThreadId,
        },
        UI::{
            Input::KeyboardAndMouse::{
                HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
            },
            Shell::{
                FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOERRORUI, FOFX_EARLYFAILURE,
                FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IShellItem,
                SHCreateItemFromParsingName, SHOpenFolderAndSelectItems, SHParseDisplayName,
                ShellExecuteW,
            },
            WindowsAndMessaging::{
                GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SW_SHOWNORMAL,
                WM_HOTKEY, WM_QUIT,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::hotkey::Hotkey;

#[derive(Debug, thiserror::Error)]
pub enum HotkeyError {
    #[error("O atalho global já está em uso.")]
    Busy,
    #[error("Não foi possível registrar o atalho global.")]
    Failed,
}

pub struct Registration {
    id: u32,
    thread: Option<thread::JoinHandle<()>>,
}

impl Registration {
    pub fn start(key: Hotkey, press: impl Fn() + Send + 'static) -> Result<Self, HotkeyError> {
        let (send, recv) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("clips-hotkey".into())
            .spawn(move || {
                let mut message = MSG::default();
                // SAFETY: a fila e os atalhos pertencem a esta thread.
                unsafe {
                    let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                    let result = RegisterHotKey(
                        None,
                        1,
                        HOT_KEY_MODIFIERS(key.modifiers) | MOD_NOREPEAT,
                        key.key,
                    )
                    .map(|()| GetCurrentThreadId())
                    .map_err(|error| {
                        if error.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
                            HotkeyError::Busy
                        } else {
                            HotkeyError::Failed
                        }
                    });
                    let registered = result.is_ok();
                    if send.send(result).is_ok() && registered {
                        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                            if message.message == WM_HOTKEY && message.wParam.0 == 1 {
                                press();
                            }
                        }
                    }
                    if registered {
                        let _ = UnregisterHotKey(None, 1);
                    }
                }
            })
            .map_err(|_| HotkeyError::Failed)?;
        let id = recv.recv().map_err(|_| HotkeyError::Failed)??;
        Ok(Self {
            id,
            thread: Some(thread),
        })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: a fila já foi criada antes de publicar o id.
        let posted =
            unsafe { PostThreadMessageW(self.id, WM_QUIT, Default::default(), Default::default()) };
        if posted.is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

fn wide(path: &Path) -> Result<Vec<u16>> {
    let mut result: Vec<_> = path.as_os_str().encode_wide().collect();
    ensure!(!result.contains(&0), "Caminho de clip inválido.");
    result.push(0);
    Ok(result)
}

pub fn open(path: &Path) -> Result<()> {
    let path = wide(path)?;
    // SAFETY: o caminho termina em NUL e os argumentos opcionais são nulos.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(result.0 as isize > 32, "Não foi possível abrir o clip.");
    Ok(())
}

struct Com;

impl Com {
    fn initialize() -> Result<Self> {
        // SAFETY: a inicialização e a finalização acontecem na mesma thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: cada instância corresponde a uma inicialização bem-sucedida.
        unsafe { CoUninitialize() }
    }
}

pub fn reveal(path: &Path) -> Result<()> {
    let _com = Com::initialize()?;
    let path = wide(path)?;
    // SAFETY: o caminho é UTF-16 terminado em NUL. O PIDL retornado pertence a esta chamada.
    unsafe {
        let mut item = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut item, 0, None)?;
        let result = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item.cast()));
        result?;
    }
    Ok(())
}

pub fn copy(paths: &[String]) -> Result<()> {
    use clipboard_win::{Clipboard, Setter, formats::FileList};
    let result = Clipboard::new_attempts(5).and_then(|_clipboard| FileList.write_clipboard(paths));
    result.map_err(|_| {
        anyhow::anyhow!("Não foi possível copiar os arquivos para a área de transferência.")
    })
}

pub fn recycle(path: &Path) -> Result<()> {
    let _com = Com::initialize()?;
    let wide_path = wide(path)?;
    // SAFETY: COM está inicializado e o caminho é UTF-16 terminado em NUL.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide_path.as_ptr()), None)?;
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOperationFlags(FILEOPERATION_FLAGS(
            FOF_ALLOWUNDO.0 | FOF_NOERRORUI.0 | FOFX_EARLYFAILURE.0 | FOFX_RECYCLEONDELETE.0,
        ))?;
        operation.DeleteItem(&item, None)?;
        operation.PerformOperations()?;
        ensure!(
            !operation.GetAnyOperationsAborted()?.as_bool(),
            "O Windows não enviou o clip à Lixeira."
        );
    }
    ensure!(
        std::fs::symlink_metadata(path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "O arquivo continua no local original."
    );
    Ok(())
}
