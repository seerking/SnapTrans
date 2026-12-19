use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

use super::window::show_main_window_at;
use super::{AppState, ClipboardSuppressGuard};
use crate::capture::{self, CapturedScreen, OcrRegion};
use crate::config::OcrEngineKind;
use crate::error::{AppError, AppResult};
use crate::logging;
use crate::ocr;

pub async fn run_ocr_on_capture(
    app: AppHandle,
    captured: CapturedScreen,
    region: OcrRegion,
    copy_only: bool,
) -> Result<String, String> {
    // Perf mark: region confirmed -> OCR text ready (duration only).
    let ocr_started = std::time::Instant::now();
    // Anchor main window just below the captured selection box
    let anchor = (
        captured.bounds.x + region.x,
        captured.bounds.y + region.y + region.height as i32,
    );

    let (preferred_engine, remote_url, remote_key) = app
        .state::<AppState>()
        .config
        .lock()
        .map(|c| {
            (
                c.ocr_engine.clone(),
                c.ocr_remote_url.clone(),
                c.ocr_remote_key.clone(),
            )
        })
        .unwrap_or_else(|_| (OcrEngineKind::default(), String::new(), String::new()));

    let crop_res = tokio::task::spawn_blocking(move || captured.crop_bgra8(&region))
        .await
        .map_err(|e| format!("裁剪线程异常: {e}"))
        .and_then(|r| r);

    let ocr_res = match crop_res {
        Err(e) => Err(e),
        Ok((cropped, cw, ch)) => {
            if preferred_engine == OcrEngineKind::RemoteOcr {
                match ocr::remote::recognize_bgra8(&remote_url, &remote_key, &cropped, cw, ch).await
                {
                    Ok(text) if !text.trim().is_empty() => Ok(text),
                    Ok(_) | Err(_) => {
                        let app_for_ocr = app.clone();
                        tokio::task::spawn_blocking(move || {
                            let st = app_for_ocr.state::<AppState>();
                            if !st.updating.load(Ordering::SeqCst)
                                && st.rapid_ocr.is_installed(&app_for_ocr)
                            {
                                if let Ok(text) = st
                                    .rapid_ocr
                                    .recognize_bgra8_blocking(&app_for_ocr, &cropped, cw, ch)
                                {
                                    if !text.trim().is_empty() {
                                        return Ok(text);
                                    }
                                }
                            }
                            ocr::recognize_windows_bgra8(&cropped, cw, ch)
                        })
                        .await
                        .map_err(|e| format!("OCR 线程异常: {e}"))
                        .and_then(|r| r)
                    }
                }
            } else {
                let app_for_ocr = app.clone();
                tokio::task::spawn_blocking(move || {
                    let st = app_for_ocr.state::<AppState>();

                    if preferred_engine == OcrEngineKind::RapidOcr
                        && !st.updating.load(Ordering::SeqCst)
                        && st.rapid_ocr.is_installed(&app_for_ocr)
                    {
                        match st
                            .rapid_ocr
                            .recognize_bgra8_blocking(&app_for_ocr, &cropped, cw, ch)
                        {
                            Ok(text) if !text.trim().is_empty() => return Ok(text),
                            Ok(_) => {
                                // Empty result from RapidOCR: try Windows OCR as a second chance
                                if let Ok(win_text) = ocr::recognize_windows_bgra8(&cropped, cw, ch)
                                {
                                    if !win_text.trim().is_empty() {
                                        return Ok(win_text);
                                    }
                                }
                                return Ok(String::new());
                            }
                            Err(rapid_err) => {
                                // Error message stays out of the log; engine + fallback is enough.
                                logging::warn(
                                    "ocr.fallback",
                                    &[("engine", "rapid_ocr"), ("fallback", "windows_ocr")],
                                );
                                // Seamless fallback to built-in Windows OCR if RapidOCR fails
                                return ocr::recognize_windows_bgra8(&cropped, cw, ch).map_err(
                                    |win_err| format!("{rapid_err}；Windows OCR 兜底失败: {win_err}"),
                                );
                            }
                        }
                    }

                    ocr::recognize_windows_bgra8(&cropped, cw, ch)
                })
                .await
                .map_err(|e| format!("OCR 线程异常: {e}"))
                .and_then(|r| r)
            }
        }
    };

    crate::perf::record("screenshot_ocr", ocr_started);

    if copy_only {
        if let Ok(ref text) = ocr_res {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let text_to_copy = trimmed.to_string();
                let state = app.state::<AppState>();
                let _guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);

                let text_for_win = text_to_copy.clone();
                let copy_res = tokio::task::spawn_blocking(move || {
                    capture::clipboard::write_unicode_text(&text_for_win)
                })
                .await
                .map_err(|e| format!("剪贴板写入线程异常: {e}"))
                .and_then(|r| r)
                .or_else(|_| {
                    app.clipboard()
                        .write_text(text_to_copy.clone())
                        .map_err(|e| format!("写入剪贴板失败: {e}"))
                });

                state
                    .last_clipboard_seq
                    .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

                let (copied, copy_error) = match copy_res {
                    Ok(()) => (true, None),
                    Err(e) => (false, Some(e)),
                };

                let app_show = app.clone();
                let _ = app.run_on_main_thread(move || {
                    show_main_window_at(&app_show, Some(anchor));
                });

                let _ = app.emit(
                    "snaptrans:ocr-extracted",
                    serde_json::json!({
                        "text": text_to_copy,
                        "copied": copied,
                        "copyError": copy_error,
                    }),
                );
                return Ok(text_to_copy);
            }
        }
    }

    let app_show = app.clone();
    let _ = app.run_on_main_thread(move || {
        show_main_window_at(&app_show, Some(anchor));
    });

    match ocr_res {
        Ok(text) => {
            if text.trim().is_empty() {
                let _ = app.emit("snaptrans:error", "未在选区识别到文字".to_string());
            } else {
                let _ = app.emit("snaptrans:incoming-text", text.clone());
            }
            Ok(text)
        }
        Err(err) => {
            logging::warn("ocr.failed", &[("engine", "capture_ocr")]);
            let _ = app.emit("snaptrans:error", err.clone());
            Err(err)
        }
    }
}

/// Extracts text from a Base64-encoded PNG image (pasted, dragged, or chosen from disk)
/// using the user's configured OCR engine with automatic local fallback.
#[tauri::command]
pub async fn ocr_image_base64(app: AppHandle, image_base64: String) -> AppResult<String> {
    let (preferred_engine, remote_url, remote_key) = app
        .state::<AppState>()
        .config
        .lock()
        .map(|c| {
            (
                c.ocr_engine.clone(),
                c.ocr_remote_url.clone(),
                c.ocr_remote_key.clone(),
            )
        })
        .unwrap_or_else(|_| (OcrEngineKind::default(), String::new(), String::new()));

    let mut primary_err: Option<AppError> = None;

    if preferred_engine == OcrEngineKind::RemoteOcr {
        match ocr::remote::recognize_base64(&remote_url, &remote_key, &image_base64).await {
            Ok(text) if !text.trim().is_empty() => return Ok(text),
            Ok(_) => {}
            Err(err) => {
                logging::log_app_error(
                    "ocr.fallback",
                    &err,
                    &[("engine", "remote_ocr"), ("fallback", "local_ocr")],
                );
                primary_err = Some(err);
            }
        }
    }

    let app_for_ocr = app.clone();
    tokio::task::spawn_blocking(move || {
        let st = app_for_ocr.state::<AppState>();
        let mut rapid_err: Option<String> = None;

        if (preferred_engine == OcrEngineKind::RapidOcr
            || preferred_engine == OcrEngineKind::RemoteOcr)
            && !st.updating.load(Ordering::SeqCst)
            && st.rapid_ocr.is_installed(&app_for_ocr)
        {
            match st
                .rapid_ocr
                .recognize_base64_blocking(&app_for_ocr, &image_base64)
            {
                Ok(text) if !text.trim().is_empty() => return Ok(text),
                Ok(_) => {}
                Err(err) => {
                    logging::warn(
                        "ocr.fallback",
                        &[("engine", "rapid_ocr"), ("fallback", "windows_ocr")],
                    );
                    rapid_err = Some(err);
                }
            }
        }

        let png_bytes = ocr::decode_base64(&image_base64).map_err(AppError::engine)?;
        let (bgra, w, h) = ocr::decode_png_to_bgra8(&png_bytes).map_err(AppError::engine)?;
        match ocr::recognize_windows_bgra8(&bgra, w, h) {
            Ok(text) => Ok(text),
            Err(win_err) => {
                // Keep the primary engine's error category (e.g. remote OCR
                // auth) while preserving the combined message wording.
                let primary = rapid_err.map(AppError::engine).or(primary_err);
                match primary {
                    Some(err) => {
                        let message = format!("{}；Windows OCR 兜底失败: {win_err}", err.message());
                        Err(err.with_message(message))
                    }
                    None => Err(AppError::engine(win_err)),
                }
            }
        }
    })
    .await
    .map_err(|e| AppError::internal(format!("图片 OCR 线程异常: {e}")))?
}
