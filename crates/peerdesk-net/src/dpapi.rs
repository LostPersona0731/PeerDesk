//! Encrypt secrets at rest with the Windows Data Protection API.
//!
//! Data is bound to the current Windows user account: other users on the
//! machine, or someone who copies the file elsewhere, cannot decrypt it.
//! Elsewhere this is a no-op until a platform keyring is wired in.

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use anyhow::{Context, Result};
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::Cryptography::{
                CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
            },
        },
        core::w,
    };

    pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
        let input = blob(data);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `input` points into `data`, which outlives the call; DPAPI
        // allocates `out` with LocalAlloc and we free it in `take`.
        unsafe {
            CryptProtectData(
                &input,
                w!("PeerDesk identity"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
        .context("CryptProtectData failed")?;
        Ok(take(out))
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
        let input = blob(data);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`.
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
        .context("CryptUnprotectData failed (file from another Windows user or machine?)")?;
        Ok(take(out))
    }

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr().cast_mut(),
        }
    }

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: DPAPI returned a LocalAlloc'd buffer of `cbData` bytes.
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
            v
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::Result;

    pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
        Ok(data.to_vec())
    }
}

pub use imp::{protect, unprotect};

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip() {
        let secret = [42u8; 32];
        let sealed = super::protect(&secret).unwrap();
        if cfg!(windows) {
            assert_ne!(&sealed[..], &secret[..]);
        }
        assert_eq!(super::unprotect(&sealed).unwrap(), secret);
    }
}
