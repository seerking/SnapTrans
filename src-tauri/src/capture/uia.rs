//! Windows UI Automation (UIA) selection reader on a dedicated warmed COM STA thread.
//!
//! Reading selected text via `UIA_TextPattern` leaves the user's clipboard completely untouched,
//! avoids injecting `Ctrl+C`, and detects password fields via `CurrentIsPassword()`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaReadResult {
    /// Non-empty text was read directly from the focused/foreground control.
    Text(String),
    /// The focused control is a password input; callers must NOT fall back to Ctrl+C.
    PasswordBlocked,
    /// The control explicitly exposes `UIA_TextPattern`, and its selection is empty (0 chars).
    EmptySelection,
    /// Control does not expose `UIA_TextPattern` or timed out.
    Unavailable,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::UiaReadResult;
    use std::collections::VecDeque;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
        UIA_TextPatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    const MAX_SELECTION_CHARS: i32 = 100_000;
    const SEARCH_MAX_NODES: usize = 120;
    const SEARCH_BUDGET: Duration = Duration::from_millis(180);

    enum Req {
        WarmUp,
        ReadSelection(Sender<UiaReadResult>),
    }

    struct UiaWorker {
        tx: Sender<Req>,
    }

    static WORKER: OnceLock<UiaWorker> = OnceLock::new();

    fn worker() -> &'static UiaWorker {
        WORKER.get_or_init(|| {
            let (tx, rx): (Sender<Req>, Receiver<Req>) = channel();
            let _ = std::thread::Builder::new()
                .name("snaptrans-uia".into())
                .spawn(move || {
                    let auto: Option<IUIAutomation> = unsafe {
                        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
                    };

                    for req in rx {
                        match req {
                            Req::WarmUp => {
                                // Touch GetFocusedElement once so COM proxy/stub DLLs are already loaded.
                                if let Some(ref a) = auto {
                                    let _ = unsafe { a.GetFocusedElement() };
                                }
                            }
                            Req::ReadSelection(reply) => {
                                let res = auto
                                    .as_ref()
                                    .map(read_selection_inner)
                                    .unwrap_or(UiaReadResult::Unavailable);
                                let _ = reply.send(res);
                            }
                        }
                    }
                });
            UiaWorker { tx }
        })
    }

    pub fn warm_up() {
        let _ = worker().tx.send(Req::WarmUp);
    }

    pub fn read_selection(timeout: Duration) -> UiaReadResult {
        let (rtx, rrx) = channel();
        if worker().tx.send(Req::ReadSelection(rtx)).is_err() {
            return UiaReadResult::Unavailable;
        }
        rrx.recv_timeout(timeout).unwrap_or(UiaReadResult::Unavailable)
    }

    fn is_password(el: &IUIAutomationElement) -> bool {
        unsafe { el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) }
    }

    fn extract_text_selection(el: &IUIAutomationElement) -> UiaReadResult {
        if is_password(el) {
            return UiaReadResult::PasswordBlocked;
        }
        unsafe {
            let Ok(pattern) = el.GetCurrentPattern(UIA_TextPatternId) else {
                return UiaReadResult::Unavailable;
            };
            let Ok(text_pattern) = pattern.cast::<IUIAutomationTextPattern>() else {
                return UiaReadResult::Unavailable;
            };
            let Ok(ranges) = text_pattern.GetSelection() else {
                return UiaReadResult::EmptySelection;
            };
            let len = ranges.Length().unwrap_or(0);
            if len <= 0 {
                return UiaReadResult::EmptySelection;
            }
            let mut parts = Vec::with_capacity(len as usize);
            for i in 0..len {
                if let Ok(range) = ranges.GetElement(i) {
                    if let Ok(bstr) = range.GetText(MAX_SELECTION_CHARS) {
                        let s = bstr.to_string();
                        if !s.is_empty() {
                            parts.push(s);
                        }
                    }
                }
            }
            let joined = parts.join("\n");
            if joined.trim().is_empty() {
                UiaReadResult::EmptySelection
            } else {
                UiaReadResult::Text(joined)
            }
        }
    }

    fn read_selection_inner(auto: &IUIAutomation) -> UiaReadResult {
        unsafe {
            let mut saw_text_pattern = false;

            // Fast path: check the currently focused element first.
            if let Ok(focused) = auto.GetFocusedElement() {
                if is_password(&focused) {
                    return UiaReadResult::PasswordBlocked;
                }
                let class_name = focused
                    .CurrentClassName()
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                if class_name != "#32769" {
                    match extract_text_selection(&focused) {
                        UiaReadResult::Text(t) => return UiaReadResult::Text(t),
                        UiaReadResult::PasswordBlocked => return UiaReadResult::PasswordBlocked,
                        UiaReadResult::EmptySelection => saw_text_pattern = true,
                        UiaReadResult::Unavailable => {}
                    }
                }
            }

            // Fallback bounded BFS over the foreground window's control tree for apps
            // where focus stays on a container rather than the text surface.
            let hwnd = GetForegroundWindow();
            if hwnd == HWND::default() {
                return if saw_text_pattern {
                    UiaReadResult::EmptySelection
                } else {
                    UiaReadResult::Unavailable
                };
            }
            let Ok(walker) = auto.ControlViewWalker() else {
                return if saw_text_pattern {
                    UiaReadResult::EmptySelection
                } else {
                    UiaReadResult::Unavailable
                };
            };
            let Ok(root) = auto.ElementFromHandle(hwnd) else {
                return if saw_text_pattern {
                    UiaReadResult::EmptySelection
                } else {
                    UiaReadResult::Unavailable
                };
            };

            let started = Instant::now();
            let mut queue = VecDeque::from([root]);
            let mut visited = 0usize;

            while let Some(node) = queue.pop_front() {
                if visited >= SEARCH_MAX_NODES || started.elapsed() >= SEARCH_BUDGET {
                    break;
                }
                visited += 1;

                match extract_text_selection(&node) {
                    UiaReadResult::Text(t) => return UiaReadResult::Text(t),
                    UiaReadResult::PasswordBlocked => continue,
                    UiaReadResult::EmptySelection => saw_text_pattern = true,
                    UiaReadResult::Unavailable => {}
                }

                let mut child = walker.GetFirstChildElement(&node).ok();
                while let Some(c) = child {
                    child = walker.GetNextSiblingElement(&c).ok();
                    queue.push_back(c);
                }
            }

            if saw_text_pattern {
                UiaReadResult::EmptySelection
            } else {
                UiaReadResult::Unavailable
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::UiaReadResult;
    use std::time::Duration;

    pub fn warm_up() {}

    pub fn read_selection(_timeout: Duration) -> UiaReadResult {
        UiaReadResult::Unavailable
    }
}

pub use imp::{read_selection, warm_up};
