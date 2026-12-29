use std::io;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};

pub fn is_missing(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code == ERROR_FILE_NOT_FOUND.to_hresult().0 || code == ERROR_PATH_NOT_FOUND.to_hresult().0
    })
}

#[cfg(test)]
pub(crate) struct TestKey(pub String);

#[cfg(test)]
impl TestKey {
    pub fn new(tag: &str) -> Self {
        let path = format!(
            r"Software\csclient-rs-tests\{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        windows_registry::CURRENT_USER.create(&path).unwrap();
        Self(path)
    }

    pub fn root(&self) -> windows_registry::Key {
        windows_registry::CURRENT_USER.open(&self.0).unwrap()
    }
}

#[cfg(test)]
impl Drop for TestKey {
    fn drop(&mut self) {
        if let Err(error) = windows_registry::CURRENT_USER
            .remove_tree(&self.0)
            .map_err(io::Error::from)
            && !is_missing(&error)
        {
            tracing::warn!(%error, "falha ao remover chave de teste");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Win32::Foundation::ERROR_ACCESS_DENIED, core::Error};

    #[test]
    fn recognizes_missing_registry_hresult() {
        for code in [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND] {
            let error = io::Error::from(Error::from_hresult(code.to_hresult()));
            assert!(is_missing(&error));
        }
        assert!(!is_missing(&io::Error::from(Error::from_hresult(
            ERROR_ACCESS_DENIED.to_hresult()
        ))));
    }
}
