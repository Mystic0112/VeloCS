use std::slice;

use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    core::PCWSTR,
};
use zeroize::Zeroize;

use super::{CipherError, TokenCipher};

pub struct Dpapi;

impl TokenCipher for Dpapi {
    fn protect(&self, bytes: &[u8]) -> Result<Vec<u8>, CipherError> {
        transform(bytes, true)
    }

    fn unprotect(&self, bytes: &[u8]) -> Result<Vec<u8>, CipherError> {
        transform(bytes, false)
    }
}

struct Output(CRYPT_INTEGER_BLOB);

impl Drop for Output {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            let len = self.0.cbData as usize;
            // SAFETY: DPAPI returned this uniquely owned allocation and its byte length.
            // The slice is used only before freeing the allocation and within isize::MAX.
            unsafe {
                if len <= isize::MAX as usize {
                    slice::from_raw_parts_mut(self.0.pbData, len).zeroize();
                }
                let _ = LocalFree(Some(HLOCAL(self.0.pbData.cast())));
            }
        }
    }
}

fn transform(bytes: &[u8], protect: bool) -> Result<Vec<u8>, CipherError> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| CipherError)?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = Output(CRYPT_INTEGER_BLOB::default());
    // SAFETY: The input bytes live through the call and DPAPI reads the input.
    // The output blob is writable, and all optional pointers are null.
    unsafe {
        if protect {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        }
    }
    .map_err(|_| CipherError)?;
    let len = usize::try_from(output.0.cbData).map_err(|_| CipherError)?;
    if output.0.pbData.is_null() || len == 0 || len > isize::MAX as usize {
        return Err(CipherError);
    }
    // SAFETY: Successful DPAPI returned a non-null buffer of the checked length.
    Ok(unsafe { slice::from_raw_parts(output.0.pbData, len) }.to_vec())
}
