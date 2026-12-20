//! Bounded, deterministic file-level parallelism (issue #208).
//!
//! Uses only `std::thread::scope` (zero external dependencies) with an explicit
//! worker ceiling (`LEKALO_JOBS` / `LEKALO_THREADS`, clamped to `1..=16`,
//! defaulting to `available_parallelism().clamp(1, 8)`).
//!
//! Determinism and safety guarantees:
//! - Every parallel map preserves exact input index order (`0..items.len()`).
//! - Small workloads (`items.len() < min_items`) and single-CPU hosts run
//!   inline on the calling thread with zero thread-spawn overhead.
//! - Calling thread participates as worker #0, spawning at most `workers - 1`
//!   auxiliary threads with a bounded 4 MiB stack.
//! - If thread creation fails under tight `RLIMIT_NPROC` / cgroup `pids.max`
//!   confinement, remaining work silently drains on the calling thread.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Default upper bound when `LEKALO_JOBS` / `LEKALO_THREADS` is unset.
pub const DEFAULT_MAX_WORKERS: usize = 8;

/// Hard upper bound even when an operator supplies a larger value.
pub const MAX_WORKERS: usize = 16;

/// Bounded per-worker stack (4 MiB): avoids Windows 1 MiB default-stack
/// overflow on deeply nested YAML while keeping stack footprint small.
const WORKER_STACK_BYTES: usize = 4 * 1024 * 1024;

/// Effective worker count resolved once from `LEKALO_JOBS` / `LEKALO_THREADS`
/// and host CPU availability.
pub fn worker_count() -> usize {
    static WORKERS: OnceLock<usize> = OnceLock::new();
    *WORKERS.get_or_init(|| {
        let jobs = std::env::var_os("LEKALO_JOBS");
        let threads = std::env::var_os("LEKALO_THREADS");
        let available = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);
        parse_worker_count(jobs.as_deref(), threads.as_deref(), available)
    })
}

pub(crate) fn parse_worker_count(
    jobs: Option<&OsStr>,
    threads: Option<&OsStr>,
    available: usize,
) -> usize {
    let explicit = jobs
        .filter(|value| !value.is_empty())
        .or_else(|| threads.filter(|value| !value.is_empty()));
    if let Some(raw) = explicit {
        if let Some(parsed) = raw
            .to_str()
            .and_then(|text| text.trim().parse::<usize>().ok())
        {
            return parsed.clamp(1, MAX_WORKERS);
        }
    }
    available.clamp(1, DEFAULT_MAX_WORKERS)
}

/// Apply `f` to every item in `items`, returning results in exact input order.
///
/// Runs sequentially when `worker_count() <= 1` or `items.len() < min_items`.
pub fn map_ordered<T, R, F>(items: &[T], min_items: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    map_ordered_with_workers(items, worker_count(), min_items, f)
}

/// Apply `f` to every item in `items` using at most `workers` threads,
/// returning results in exact input order (`0..items.len()`).
pub fn map_ordered_with_workers<T, R, F>(
    items: &[T],
    workers: usize,
    min_items: usize,
    f: F,
) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    let workers = workers.clamp(1, MAX_WORKERS).min(items.len());
    if workers <= 1 || items.len() < min_items.max(2) {
        return items.iter().map(f).collect();
    }

    let next_index = AtomicUsize::new(0);
    let len = items.len();
    let f_ref = &f;
    let next_ref = &next_index;

    let all_chunks: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers.saturating_sub(1));
        for _ in 1..workers {
            let spawned = std::thread::Builder::new()
                .name("lekalo-worker".to_owned())
                .stack_size(WORKER_STACK_BYTES)
                .spawn_scoped(scope, move || {
                    let mut local = Vec::new();
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= len {
                            break;
                        }
                        local.push((idx, f_ref(&items[idx])));
                    }
                    local
                });
            if let Ok(handle) = spawned {
                handles.push(handle);
            } else {
                // Confined / RLIMIT_NPROC fallback: stop spawning and let the
                // calling thread + active workers drain the remaining items.
                break;
            }
        }

        // Calling thread acts as worker #0.
        let mut main_local = Vec::new();
        loop {
            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
            if idx >= len {
                break;
            }
            main_local.push((idx, f_ref(&items[idx])));
        }

        let mut chunks = Vec::with_capacity(handles.len() + 1);
        chunks.push(main_local);
        for handle in handles {
            match handle.join() {
                Ok(local) => chunks.push(local),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        }
        chunks
    });

    let mut slots: Vec<Option<R>> = Vec::with_capacity(len);
    slots.resize_with(len, || None);
    for chunk in all_chunks {
        for (idx, value) in chunk {
            slots[idx] = Some(value);
        }
    }
    slots
        .into_iter()
        .map(|slot| slot.expect("every input index processed exactly once"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_count_parsing_clamps_and_falls_back() {
        assert_eq!(parse_worker_count(None, None, 1), 1);
        assert_eq!(parse_worker_count(None, None, 4), 4);
        assert_eq!(parse_worker_count(None, None, 32), DEFAULT_MAX_WORKERS);
        assert_eq!(parse_worker_count(Some(OsStr::new("1")), None, 8), 1);
        assert_eq!(parse_worker_count(Some(OsStr::new("0")), None, 8), 1);
        assert_eq!(parse_worker_count(Some(OsStr::new("6")), None, 2), 6);
        assert_eq!(
            parse_worker_count(Some(OsStr::new("999")), None, 4),
            MAX_WORKERS
        );
        assert_eq!(
            parse_worker_count(None, Some(OsStr::new("3")), 8),
            3,
            "LEKALO_THREADS alias works when LEKALO_JOBS is unset"
        );
        assert_eq!(
            parse_worker_count(Some(OsStr::new("2")), Some(OsStr::new("7")), 8),
            2,
            "LEKALO_JOBS takes priority over LEKALO_THREADS"
        );
        assert_eq!(
            parse_worker_count(Some(OsStr::new("invalid")), None, 4),
            4,
            "invalid env value falls back to host parallelism"
        );
    }

    #[test]
    fn map_ordered_is_identical_across_1_2_4_8_workers() {
        let items: Vec<usize> = (0..257).collect();
        let baseline = map_ordered_with_workers(&items, 1, 2, |n| format!("item-{n:04}:{}", n * n));
        for workers in [2, 4, 8] {
            let actual =
                map_ordered_with_workers(&items, workers, 2, |n| format!("item-{n:04}:{}", n * n));
            assert_eq!(actual, baseline, "output differed at workers={workers}");
        }
    }
}
