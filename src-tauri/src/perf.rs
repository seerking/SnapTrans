//! Performance timing marks for the key user-visible paths.
//!
//! Only durations are recorded — never source text, translations,
//! screenshots or keys. Each sample is one `perf.sample` log line and
//! is folded into a bounded in-memory aggregate that the diagnostics
//! export summarises as count / avg / min / max / last per metric,
//! so "is it slow?" can be answered from a report instead of a guess.
//!
//! Metrics:
//! * `cold_start` — process entry (`run`) to end of Tauri `setup`.
//! * `selection_to_badge` / `selection_to_radial` — mouse-up selection
//!   detected by the hook consumer to the floating badge / radial
//!   menu actually shown on the main thread.
//! * `screenshot_ocr` — screenshot region confirmed to OCR text ready
//!   (first text handed to the UI / clipboard).
//! * `frontend_ready`, `translate_first_chunk`, `ocr_image_extract`,
//!   `cache_hit` — reported by the frontend via `record_perf_sample`.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::error::{AppError, AppResult};
use crate::logging;

/// Metrics the frontend may report; anything else is rejected so the
/// IPC surface cannot be used to write arbitrary log events.
const FRONTEND_METRICS: &[&str] = &[
    "frontend_ready",
    "translate_first_chunk",
    "ocr_image_extract",
    "cache_hit",
];

/// Sanity cap: a sample above this is a clock bug, not a slow path.
const MAX_SAMPLE_MS: f64 = 10.0 * 60.0 * 1000.0;

#[derive(Debug, Clone, Copy)]
struct Aggregate {
    count: u64,
    sum_ms: f64,
    min_ms: f64,
    max_ms: f64,
    last_ms: f64,
}

impl Aggregate {
    fn new(ms: f64) -> Self {
        Self {
            count: 1,
            sum_ms: ms,
            min_ms: ms,
            max_ms: ms,
            last_ms: ms,
        }
    }

    fn add(&mut self, ms: f64) {
        self.count += 1;
        self.sum_ms += ms;
        self.min_ms = self.min_ms.min(ms);
        self.max_ms = self.max_ms.max(ms);
        self.last_ms = ms;
    }

    fn avg_ms(&self) -> f64 {
        self.sum_ms / self.count as f64
    }
}

fn registry() -> &'static Mutex<BTreeMap<&'static str, Aggregate>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<&'static str, Aggregate>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn record_aggregate(metric: &'static str, elapsed_ms: f64) {
    if let Ok(mut map) = registry().lock() {
        match map.get_mut(metric) {
            Some(agg) => agg.add(elapsed_ms),
            None => {
                map.insert(metric, Aggregate::new(elapsed_ms));
            }
        }
    }
}

/// Records one Rust-side timing sample. `metric` is a compile-time
/// name from the list in the module docs.
pub fn record(metric: &'static str, started: Instant) {
    record_ms(metric, started.elapsed().as_secs_f64() * 1000.0);
}

pub fn record_ms(metric: &'static str, elapsed_ms: f64) {
    if !elapsed_ms.is_finite() || !(0.0..=MAX_SAMPLE_MS).contains(&elapsed_ms) {
        return;
    }
    record_aggregate(metric, elapsed_ms);
    let elapsed = format!("{elapsed_ms:.1}");
    logging::info(
        "perf.sample",
        &[("metric", metric), ("elapsed_ms", elapsed.as_str())],
    );
}

/// Frontend entry point (`record_perf_sample` command). Validates the
/// metric against the allow-list and maps it to a `&'static str`.
#[tauri::command]
pub fn record_perf_sample(metric: String, elapsed_ms: f64) -> AppResult<()> {
    let Some(&known) = FRONTEND_METRICS.iter().find(|&&m| m == metric) else {
        return Err(AppError::config(format!("未知性能指标: {metric}")));
    };
    record_ms(known, elapsed_ms);
    Ok(())
}

fn format_summary(map: &BTreeMap<&'static str, Aggregate>) -> String {
    if map.is_empty() {
        return "（暂无采样）".to_string();
    }
    map.iter()
        .map(|(metric, agg)| {
            format!(
                "{metric}: count={} avg_ms={:.1} min_ms={:.1} max_ms={:.1} last_ms={:.1}",
                agg.count,
                agg.avg_ms(),
                agg.min_ms,
                agg.max_ms,
                agg.last_ms
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One line per metric for the diagnostics report. Durations only.
pub fn summary() -> String {
    match registry().lock() {
        Ok(map) => format_summary(&map),
        Err(_) => "（性能采样读取失败）".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_math() {
        let mut agg = Aggregate::new(100.0);
        agg.add(50.0);
        agg.add(200.0);
        assert_eq!(agg.count, 3);
        assert!((agg.avg_ms() - 350.0 / 3.0).abs() < 1e-9);
        assert_eq!(agg.min_ms, 50.0);
        assert_eq!(agg.max_ms, 200.0);
        assert_eq!(agg.last_ms, 200.0);
    }

    #[test]
    fn summary_format_and_empty() {
        assert_eq!(format_summary(&BTreeMap::new()), "（暂无采样）");
        let mut map = BTreeMap::new();
        let mut agg = Aggregate::new(10.0);
        agg.add(30.0);
        map.insert("cold_start", agg);
        assert_eq!(
            format_summary(&map),
            "cold_start: count=2 avg_ms=20.0 min_ms=10.0 max_ms=30.0 last_ms=30.0"
        );
    }

    #[test]
    fn frontend_metric_allow_list() {
        assert!(record_perf_sample("frontend_ready".into(), 123.0).is_ok());
        assert!(record_perf_sample("translate_first_chunk".into(), 1.0).is_ok());
        let err = record_perf_sample("source_text".into(), 1.0).unwrap_err();
        assert_eq!(err.code(), "config");
        // Out-of-range samples are dropped, not recorded as errors.
        assert!(record_perf_sample("cache_hit".into(), f64::NAN).is_ok());
        assert!(record_perf_sample("cache_hit".into(), -5.0).is_ok());
    }
}
