/// Windows DPAPI encryption for local API keys and HKCU Run registry auto-startup.

const DPAPI_PREFIX: &str = "dpapi:";

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        let byte = u8::from_str_radix(&hex[i..i + 2], 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // Volatile write prevents the compiler from eliding the wipe
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

#[cfg(target_os = "windows")]
pub fn encrypt_secret(plain: &str) -> Result<String, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if plain.is_empty() || plain.starts_with(DPAPI_PREFIX) {
        return Ok(plain.to_string());
    }

    let mut input = plain.as_bytes().to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .is_ok()
    };
    zeroize_bytes(&mut input);

    if !ok || out_blob.pbData.is_null() {
        return Err("Windows DPAPI 加密 API Key 失败，已中止明文落盘".into());
    }

    let cipher = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let hex = bytes_to_hex(slice);
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut _));
        hex
    };

    Ok(format!("{DPAPI_PREFIX}{cipher}"))
}

#[cfg(not(target_os = "windows"))]
pub fn encrypt_secret(plain: &str) -> Result<String, String> {
    let _ = (bytes_to_hex(&[]), zeroize_bytes(&mut []));
    Ok(plain.to_string())
}

#[cfg(target_os = "windows")]
pub fn decrypt_secret(stored: &str) -> Result<String, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let Some(hex) = stored.strip_prefix(DPAPI_PREFIX) else {
        return Ok(stored.to_string());
    };
    let Some(mut cipher) = hex_to_bytes(hex) else {
        return Err("DPAPI 密文格式损坏".into());
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .is_ok()
    };

    if !ok || out_blob.pbData.is_null() {
        return Err("Windows DPAPI 解密 API Key 失败（可能已更换设备或用户凭据）".into());
    }

    unsafe {
        let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let plain = String::from_utf8_lossy(slice).to_string();
        zeroize_bytes(slice);
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut _));
        Ok(plain)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn decrypt_secret(stored: &str) -> Result<String, String> {
    let _ = hex_to_bytes("");
    Ok(stored.strip_prefix(DPAPI_PREFIX).unwrap_or(stored).to_string())
}

#[cfg(target_os = "windows")]
pub fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    let subkey = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = to_wide("SnapTrans");

    unsafe {
        let mut hkey = HKEY::default();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        );
        if status.is_err() {
            return Err(format!("打开开机自启注册表项失败: {status:?}"));
        }

        let res = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("获取当前程序路径失败: {e}"))?;
            let quoted = format!("\"{}\" --silent", exe.to_string_lossy());
            let wide = to_wide(&quoted);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let set_status = RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                0,
                REG_SZ,
                Some(bytes),
            );
            if set_status.is_err() {
                Err(format!("写入开机自启失败: {set_status:?}"))
            } else {
                Ok(())
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
            Ok(())
        };

        let _ = RegCloseKey(hkey);
        res
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_launch_at_startup(_enabled: bool) -> Result<(), String> {
    Ok(())
}
