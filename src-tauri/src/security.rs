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
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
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
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
        Ok(plain)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn decrypt_secret(stored: &str) -> Result<String, String> {
    let _ = hex_to_bytes("");
    Ok(stored.strip_prefix(DPAPI_PREFIX).unwrap_or(stored).to_string())
}

#[cfg(target_os = "windows")]
mod win_autostart {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_BINARY,
        REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    };

    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const STARTUP_APPROVED_SUBKEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const APP_COMPAT_LAYERS_SUBKEY: &str =
        r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
    const VALUE_NAME: &str = "Yida";
    const TASK_NAME: &str = "YidaAutostart";
    // Pre-rename autostart entries; removed whenever autostart is
    // reconciled so the old exe is not launched alongside Yida.
    const LEGACY_VALUE_NAME: &str = "SnapTrans";
    const LEGACY_TASK_NAME: &str = "SnapTransAutostart";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn current_exe_normalized() -> Result<String, String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("获取当前程序路径失败: {e}"))?;
        let raw = exe.to_string_lossy();
        let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        Ok(cleaned.to_string())
    }

    fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
        let subkey_w = to_wide(subkey);
        let value_w = to_wide(value_name);
        let mut size: u32 = 0;

        let probe = unsafe {
            RegGetValueW(
                root,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
        };
        if probe.is_err() || size < 2 {
            return None;
        }

        let mut buf = vec![0u16; (size as usize + 1) / 2];
        let mut out_size = (buf.len() * 2) as u32;
        let read = unsafe {
            RegGetValueW(
                root,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                Some(&mut out_size),
            )
        };
        if read.is_err() {
            return None;
        }

        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    /// Windows 10/11 stores Task Manager startup disable state in `StartupApproved\Run`.
    /// Byte 0 even (e.g. 0x02) = enabled; odd (e.g. 0x03) = disabled.
    fn is_startup_approved_disabled() -> bool {
        let subkey_w = to_wide(STARTUP_APPROVED_SUBKEY);
        let value_w = to_wide(VALUE_NAME);
        let mut buf = [0u8; 32];
        let mut size = buf.len() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                Some(&mut size),
            )
        };
        status.is_ok() && size >= 1 && (buf[0] & 0x01) != 0
    }

    fn clear_startup_approved_entry(ensure_enabled: bool) {
        clear_startup_approved_entry_for(VALUE_NAME, ensure_enabled);
    }

    fn clear_startup_approved_entry_for(name: &str, ensure_enabled: bool) {
        let subkey_w = to_wide(STARTUP_APPROVED_SUBKEY);
        let value_w = to_wide(name);

        unsafe {
            let mut hkey = HKEY::default();
            let open = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if open.is_err() {
                return;
            }

            let del = RegDeleteValueW(hkey, PCWSTR(value_w.as_ptr()));
            if ensure_enabled && (del.is_err() && is_startup_approved_disabled()) {
                // Fallback: explicitly write the 12-byte Windows enabled marker (0x02 + 11 zero bytes)
                let enabled_bytes: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                let _ = RegSetValueExW(
                    hkey,
                    PCWSTR(value_w.as_ptr()),
                    None,
                    REG_BINARY,
                    Some(&enabled_bytes),
                );
            }
            let _ = RegCloseKey(hkey);
        }
    }

    fn has_runasadmin_compat_flag(exe_path: &str) -> bool {
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if let Some(flags) = read_reg_sz(root, APP_COMPAT_LAYERS_SUBKEY, exe_path) {
                if flags.to_ascii_uppercase().contains("RUNASADMIN") {
                    return true;
                }
            }
        }
        false
    }

    fn run_schtasks(args: &[&str]) -> Result<(), String> {
        let output = Command::new("schtasks.exe")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("调用 schtasks 失败: {e}"))?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            Err(if detail.is_empty() {
                format!("schtasks 退出码 {:?}", output.status.code())
            } else {
                detail
            })
        }
    }

    fn create_scheduled_task(exe_path: &str, highest: bool) -> Result<(), String> {
        let tr = format!("\"{exe_path}\" --silent");
        let rl = if highest { "HIGHEST" } else { "LIMITED" };
        run_schtasks(&[
            "/Create",
            "/TN",
            TASK_NAME,
            "/TR",
            &tr,
            "/SC",
            "ONLOGON",
            "/RL",
            rl,
            "/F",
        ])
    }

    fn delete_scheduled_task() {
        delete_scheduled_task_named(TASK_NAME);
    }

    fn delete_scheduled_task_named(name: &str) {
        let _ = run_schtasks(&["/Delete", "/TN", name, "/F"]);
    }

    fn write_run_key(command: &str) -> Result<(), String> {
        let subkey_w = to_wide(RUN_SUBKEY);
        let value_w = to_wide(VALUE_NAME);

        unsafe {
            let mut hkey = HKEY::default();
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                None,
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

            let wide = to_wide(command);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let set_status = RegSetValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                REG_SZ,
                Some(bytes),
            );
            let _ = RegCloseKey(hkey);

            if set_status.is_err() {
                return Err(format!("写入开机自启失败: {set_status:?}"));
            }
        }

        clear_startup_approved_entry(true);

        // Read-back verification to catch silent AV/security blocks
        match read_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, VALUE_NAME) {
            Some(actual) if actual.eq_ignore_ascii_case(command) => {}
            _ => return Err("开机自启注册表写入后校验失败（可能被安全软件拦截）".into()),
        }

        if is_startup_approved_disabled() {
            return Err("系统启动管理器已禁用 Yida，请在任务管理器「启动应用」中启用".into());
        }

        Ok(())
    }

    fn delete_run_key() {
        delete_run_key_named(VALUE_NAME);
    }

    fn delete_run_key_named(name: &str) {
        let subkey_w = to_wide(RUN_SUBKEY);
        let value_w = to_wide(name);

        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            )
            .is_ok()
            {
                let _ = RegDeleteValueW(hkey, PCWSTR(value_w.as_ptr()));
                let _ = RegCloseKey(hkey);
            }
        }
        clear_startup_approved_entry_for(name, false);
    }

    fn cleanup_legacy_autostart() {
        delete_run_key_named(LEGACY_VALUE_NAME);
        delete_scheduled_task_named(LEGACY_TASK_NAME);
    }

    pub fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
        cleanup_legacy_autostart();
        if !enabled {
            delete_run_key();
            delete_scheduled_task();
            return Ok(());
        }

        let exe = current_exe_normalized()?;
        let command = format!("\"{exe}\" --silent");

        // Windows silently skips HKCU\...\Run entries for apps marked RUNASADMIN;
        // use an ONLOGON Scheduled Task with HIGHEST privileges instead.
        if has_runasadmin_compat_flag(&exe) {
            match create_scheduled_task(&exe, true) {
                Ok(()) => {
                    delete_run_key();
                    return Ok(());
                }
                Err(_) => {
                    return Err(
                        "检测到程序设置了「以管理员身份运行」，Windows 会静默拦截普通开机自启。请以管理员身份运行一次 Yida 后重新勾选，或取消程序属性中的「以管理员身份运行」。"
                            .into(),
                    );
                }
            }
        }

        match write_run_key(&command) {
            Ok(()) => {
                delete_scheduled_task();
                Ok(())
            }
            Err(run_err) => {
                // Fallback to per-user ONLOGON Scheduled Task if HKCU\Run is blocked by AV/policy
                match create_scheduled_task(&exe, false) {
                    Ok(()) => Ok(()),
                    Err(task_err) => Err(format!(
                        "设置开机自启失败（注册表：{run_err}；计划任务：{task_err}）"
                    )),
                }
            }
        }
    }

    /// Reconciles the OS startup entry on boot so stale exe paths (after MSI/NSIS switch or move)
    /// or disabled `StartupApproved\Run` flags are repaired automatically.
    pub fn sync_launch_at_startup(enabled: bool) -> Result<(), String> {
        if !enabled {
            return Ok(());
        }

        let exe = current_exe_normalized()?;
        let expected = format!("\"{exe}\" --silent");

        // Fast path: standard HKCU\Run entry is already up to date and approved
        if !has_runasadmin_compat_flag(&exe) && !is_startup_approved_disabled() {
            if let Some(actual) = read_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, VALUE_NAME) {
                if actual.eq_ignore_ascii_case(&expected) {
                    return Ok(());
                }
            }
        }

        set_launch_at_startup(true)
    }
}

#[cfg(target_os = "windows")]
pub fn set_launch_at_startup(enabled: bool) -> Result<(), String> {
    win_autostart::set_launch_at_startup(enabled)
}

#[cfg(target_os = "windows")]
pub fn sync_launch_at_startup(enabled: bool) -> Result<(), String> {
    win_autostart::sync_launch_at_startup(enabled)
}

#[cfg(not(target_os = "windows"))]
pub fn set_launch_at_startup(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn sync_launch_at_startup(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let bytes = [0x00u8, 0x0f, 0xa5, 0xff, 0x10];
        assert_eq!(bytes_to_hex(&bytes), "000fa5ff10");
        assert_eq!(hex_to_bytes("000fa5ff10").unwrap(), bytes);
        assert_eq!(hex_to_bytes("A5FF").unwrap(), vec![0xa5, 0xff]);
    }

    #[test]
    fn hex_rejects_odd_length_and_non_hex() {
        assert!(hex_to_bytes("abc").is_none());
        assert!(hex_to_bytes("zz").is_none());
        assert_eq!(hex_to_bytes("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn zeroize_clears_buffer() {
        let mut buf = vec![1u8, 2, 3, 4];
        zeroize_bytes(&mut buf);
        assert_eq!(buf, vec![0, 0, 0, 0]);
    }
}
