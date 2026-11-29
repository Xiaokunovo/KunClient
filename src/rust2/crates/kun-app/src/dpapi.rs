//! Windows DPAPI（CryptProtectData / CryptUnprotectData，CURRENT_USER + UI_FORBIDDEN）。
//!
//! 与 C++ `kc/auth/RememberedCredentials.cpp` 逐参数对齐：描述字符串 "KunClient"，
//! flags = CRYPTPROTECT_UI_FORBIDDEN，熵/回调均为 null。非 Windows 返回 None（不降级成明文）。

#[cfg(windows)]
fn protect_bytes(plain: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
    };
    let descr: Vec<u16> = "KunClient".encode_utf16().chain(std::iter::once(0)).collect();
    let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        CryptProtectData(
            &input,
            descr.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Some(bytes)
}

#[cfg(windows)]
fn unprotect_bytes(encrypted: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: encrypted.len() as u32, pbData: encrypted.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Some(bytes)
}

pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    { protect_bytes(plain) }
    #[cfg(not(windows))]
    { let _ = plain; None }
}

pub fn unprotect(encrypted: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    { unprotect_bytes(encrypted) }
    #[cfg(not(windows))]
    { let _ = encrypted; None }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(windows)]
    fn dpapi_roundtrip() {
        let data = b"hello dpapi";
        let enc = super::protect(data).expect("protect");
        assert_ne!(enc, data.to_vec());
        assert_eq!(super::unprotect(&enc).unwrap(), data.to_vec());
    }
}
