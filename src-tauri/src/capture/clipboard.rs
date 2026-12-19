//! Full-format Windows clipboard snapshot and restore.
//!
//! Captures every global-memory clipboard format (text, HTML, RTF, DIB images, PNG, file drops, etc.)
//! byte-for-byte so selection capture and paste-back never destroy non-text clipboard contents.

/// Every readable clipboard format paired with its raw bytes.
pub type ClipboardSnapshot = Vec<(u32, Vec<u8>)>;

#[cfg(target_os = "windows")]
mod imp {
    use super::ClipboardSnapshot;
    use std::time::Duration;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
        SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };

    /// Cap single-format copy at 64 MiB to avoid OOM on gigantic uncompressed design bitmaps.
    const MAX_FORMAT_BYTES: usize = 64 * 1024 * 1024;
    /// Cap total snapshot size at 128 MiB.
    const MAX_TOTAL_BYTES: usize = 128 * 1024 * 1024;

    /// GDI/metafile handle formats are not HGLOBAL memory; Windows synthesizes them from CF_DIB / CF_UNICODETEXT.
    fn is_non_hglobal_format(fmt: u32) -> bool {
        matches!(fmt, 2 | 3 | 9 | 14 | 0x0080 | 0x0081 | 0x0082 | 0x0083 | 0x008E)
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Option<Self> {
            for _ in 0..10 {
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Some(Self);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    pub fn snapshot() -> ClipboardSnapshot {
        let mut snap = Vec::new();
        let Some(_guard) = ClipboardGuard::open() else {
            return snap;
        };

        let mut total_bytes = 0usize;
        let mut fmt = 0u32;
        loop {
            fmt = unsafe { EnumClipboardFormats(fmt) };
            if fmt == 0 {
                break;
            }
            if is_non_hglobal_format(fmt) {
                continue;
            }
            unsafe {
                let Ok(handle) = GetClipboardData(fmt) else {
                    continue;
                };
                if handle.0.is_null() {
                    continue;
                }
                let hglobal = HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                if size == 0 || size > MAX_FORMAT_BYTES || total_bytes + size > MAX_TOTAL_BYTES {
                    continue;
                }
                let ptr = GlobalLock(hglobal);
                if ptr.is_null() {
                    continue;
                }
                let data = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
                let _ = GlobalUnlock(hglobal);
                total_bytes += data.len();
                snap.push((fmt, data));
            }
        }

        snap
    }

    pub fn restore(snap: &ClipboardSnapshot) -> bool {
        let Some(_guard) = ClipboardGuard::open() else {
            return false;
        };

        unsafe {
            if EmptyClipboard().is_err() {
                return false;
            }
            for (fmt, data) in snap {
                let alloc_len = data.len().max(1);
                let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, alloc_len) else {
                    continue;
                };
                let ptr = GlobalLock(hglobal) as *mut u8;
                if ptr.is_null() {
                    let _ = GlobalFree(Some(hglobal));
                    continue;
                }
                if !data.is_empty() {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
                } else {
                    *ptr = 0;
                }
                let _ = GlobalUnlock(hglobal);

                if SetClipboardData(*fmt, Some(HANDLE(hglobal.0))).is_err() {
                    let _ = GlobalFree(Some(hglobal));
                }
            }
        }
        true
    }

    /// Reliably writes UTF-16LE text (`CF_UNICODETEXT`) to the Windows clipboard with retries.
    pub fn write_unicode_text(text: &str) -> Result<(), String> {
        const CF_UNICODETEXT: u32 = 13;
        let Some(_guard) = ClipboardGuard::open() else {
            return Err("剪贴板正被其他程序占用，写入失败".into());
        };
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        unsafe {
            if EmptyClipboard().is_err() {
                return Err("清空剪贴板失败".into());
            }
            let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| format!("分配剪贴板内存失败: {e}"))?;
            let ptr = GlobalLock(hglobal) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hglobal));
                return Err("锁定剪贴板内存失败".into());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hglobal);

            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hglobal.0))).is_err() {
                let _ = GlobalFree(Some(hglobal));
                return Err("写入剪贴板数据失败".into());
            }
        }
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::ClipboardSnapshot;

    pub fn snapshot() -> ClipboardSnapshot {
        Vec::new()
    }

    pub fn restore(_snap: &ClipboardSnapshot) -> bool {
        false
    }

    pub fn write_unicode_text(_text: &str) -> Result<(), String> {
        Err("非 Windows 平台".into())
    }
}

pub use imp::{restore, snapshot, write_unicode_text};
