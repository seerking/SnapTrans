mod clipboard;
mod config_cmd;
mod diagnostics;
mod engines;
mod floating;
mod ocr_cmd;
mod overlay;
mod selection;
mod sync_cmd;
mod translate;
mod update;
mod window;

// Glob re-exports keep every command reachable as `commands::<fn>` for
// `generate_handler!` in lib.rs, and also carry Tauri's hidden `__cmd__*` /
// `__tauri_command_name_*` macros that the handler macro expands to.
pub use clipboard::*;
pub use config_cmd::*;
pub use diagnostics::*;
pub use engines::*;
pub use floating::*;
pub use ocr_cmd::*;
pub use overlay::*;
pub use selection::*;
pub use sync_cmd::*;
pub use translate::*;
pub use update::*;
pub use window::*;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tauri::{menu::MenuItem, Wry};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::config::AppConfig;
use crate::local_llm::LocalLlmManager;
use crate::ocr::rapid::RapidOcrManager;

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub pinned: Mutex<bool>,
    pub clipboard_suppress_count: AtomicUsize,
    pub capture_selection_in_flight: AtomicBool,
    pub last_clipboard_seq: AtomicU32,
    pub last_shown_ms: AtomicU64,
    pub auto_hide_suspended: AtomicBool,
    pub active_translation: Mutex<Option<(String, AbortHandle)>>,
    pub badge_anchor: Mutex<Option<(i32, i32)>>,
    pub badge_generation: AtomicU64,
    pub trigger_visible: AtomicBool,
    pub trigger_hover_paused: AtomicBool,
    pub trigger_rect: Mutex<(i32, i32, i32, i32)>,
    pub radial_anchor: Mutex<Option<(i32, i32)>>,
    pub radial_generation: AtomicU64,
    pub radial_visible: AtomicBool,
    pub radial_hover_paused: AtomicBool,
    pub radial_rect: Mutex<(i32, i32, i32, i32)>,
    pub toolbar_anchor: Mutex<Option<(i32, i32)>>,
    pub toolbar_generation: AtomicU64,
    pub toolbar_visible: AtomicBool,
    pub toolbar_hover_paused: AtomicBool,
    pub toolbar_rect: Mutex<(i32, i32, i32, i32)>,
    pub overlay_visible: AtomicBool,
    pub overlay_opening: AtomicBool,
    pub shortcuts_suspended: AtomicBool,
    pub updating: AtomicBool,
    pub tray_toggle_sel_item: Mutex<Option<Arc<MenuItem<Wry>>>>,
    pub clipboard_watch_notify: Arc<Notify>,
    pub local_llm: LocalLlmManager,
    pub rapid_ocr: RapidOcrManager,
}

struct BoolResetGuard<'a>(&'a AtomicBool);
impl Drop for BoolResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct ClipboardSuppressGuard<'a>(&'a AtomicUsize);
impl<'a> ClipboardSuppressGuard<'a> {
    fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}
impl Drop for ClipboardSuppressGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Monotonic millisecond clock immune to NTP or manual system clock jumps.
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
