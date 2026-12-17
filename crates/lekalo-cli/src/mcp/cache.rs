//! Bounded in-memory project cache for the long-lived MCP server (issue #205).
//!
//! Caches the normalized Model, compiled IR, dependency graph, and effect graph
//! per project root, keyed by the live SHA-256 fingerprint of all admitted
//! Model input files. Every lookup re-fingerprints live files through the
//! loader's structure and recovery-journal gates before reusing any cached
//! state, so edits, additions, or deletions immediately trigger a full rebuild
//! and stale results are never served.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lekalo_core::loader::{fingerprint_project_inputs, LoadSelection, NormalizedModel};
use lekalo_core::DomainResult;

use super::snapshot::domain_digest;

/// Maximum number of distinct projects retained in the MCP in-memory cache.
pub const DEFAULT_MAX_PROJECTS: usize = 16;

/// Approximate total memory cap across all cached projects (64 MiB).
pub const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Cached compilation artifacts for one project at one exact input fingerprint.
pub struct CachedProject {
    pub fingerprint: String,
    pub model: NormalizedModel,
    pub canonical_model_bytes: String,
    pub model_digest: String,
    pub compilation: Result<lekalo_core::ir::Compilation, DomainResult>,
    pub graph: Result<lekalo_core::graph::DependencyGraph, DomainResult>,
    pub effects: Result<lekalo_core::effects::EffectGraph, DomainResult>,
    pub approx_bytes: usize,
}

/// Runtime counters for cache observability and regression tests.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CacheStats {
    pub hits: usize,
    pub misses: usize,
    pub normalize_calls: usize,
    pub compile_calls: usize,
    pub graph_calls: usize,
    pub effects_calls: usize,
    pub cached_projects: usize,
    pub cached_bytes: usize,
}

struct CacheEntry {
    project: Arc<CachedProject>,
    last_used: u64,
}

#[derive(Default)]
struct CacheState {
    clock: u64,
    total_bytes: usize,
    entries: HashMap<PathBuf, CacheEntry>,
}

impl CacheState {
    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn insert(
        &mut self,
        root: PathBuf,
        project: Arc<CachedProject>,
        max_projects: usize,
        max_bytes: usize,
    ) {
        if let Some(previous) = self.entries.remove(&root) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(previous.project.approx_bytes);
        }
        if max_projects == 0 || project.approx_bytes > max_bytes {
            return;
        }
        let tick = self.next_tick();
        self.total_bytes = self.total_bytes.saturating_add(project.approx_bytes);
        self.entries.insert(
            root,
            CacheEntry {
                project,
                last_used: tick,
            },
        );
        while self.entries.len() > max_projects || self.total_bytes > max_bytes {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.total_bytes = self
                    .total_bytes
                    .saturating_sub(removed.project.approx_bytes);
            }
        }
    }
}

/// Bounded LRU in-memory project cache owned by one `ServerCatalog`.
pub struct ProjectCache {
    max_projects: usize,
    max_bytes: usize,
    state: Mutex<CacheState>,
    hits: AtomicUsize,
    misses: AtomicUsize,
    normalize_calls: AtomicUsize,
    compile_calls: AtomicUsize,
    graph_calls: AtomicUsize,
    effects_calls: AtomicUsize,
}

impl std::fmt::Debug for ProjectCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectCache")
            .field("max_projects", &self.max_projects)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

impl Default for ProjectCache {
    fn default() -> Self {
        Self::with_limits(DEFAULT_MAX_PROJECTS, DEFAULT_MAX_BYTES)
    }
}

impl ProjectCache {
    pub fn with_limits(max_projects: usize, max_bytes: usize) -> Self {
        Self {
            max_projects,
            max_bytes,
            state: Mutex::new(CacheState::default()),
            hits: AtomicUsize::new(0),
            misses: AtomicUsize::new(0),
            normalize_calls: AtomicUsize::new(0),
            compile_calls: AtomicUsize::new(0),
            graph_calls: AtomicUsize::new(0),
            effects_calls: AtomicUsize::new(0),
        }
    }

    #[cfg(test)]
    pub fn stats(&self) -> CacheStats {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            normalize_calls: self.normalize_calls.load(Ordering::Relaxed),
            compile_calls: self.compile_calls.load(Ordering::Relaxed),
            graph_calls: self.graph_calls.load(Ordering::Relaxed),
            effects_calls: self.effects_calls.load(Ordering::Relaxed),
            cached_projects: guard.entries.len(),
            cached_bytes: guard.total_bytes,
        }
    }

    /// Return the cached project if live input files match the cached
    /// fingerprint; otherwise recompute model, IR, graph, and effects.
    pub fn get_or_load(
        &self,
        selection: &LoadSelection,
    ) -> Result<Arc<CachedProject>, DomainResult> {
        let fp = fingerprint_project_inputs(selection)?;
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.entries.get(&fp.root) {
                if entry.project.fingerprint == fp.digest {
                    let cached = Arc::clone(&entry.project);
                    let tick = guard.next_tick();
                    if let Some(entry) = guard.entries.get_mut(&fp.root) {
                        entry.last_used = tick;
                    }
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(cached);
                }
            }
        }

        self.misses.fetch_add(1, Ordering::Relaxed);
        self.normalize_calls.fetch_add(1, Ordering::Relaxed);
        let model = lekalo_core::loader::normalize_model(selection)?;
        let canonical_model_bytes = lekalo_core::loader::canonical_model_bytes(&model);
        let model_digest = domain_digest("model", canonical_model_bytes.as_bytes());
        self.compile_calls.fetch_add(1, Ordering::Relaxed);
        let compilation = lekalo_core::ir::compile(&model).map_err(|failure| failure.into_result());
        let (graph, effects) = match &compilation {
            Ok(compiled) => {
                self.graph_calls.fetch_add(1, Ordering::Relaxed);
                let graph =
                    lekalo_core::graph::build(&compiled.project).map_err(DomainResult::invalid);
                self.effects_calls.fetch_add(1, Ordering::Relaxed);
                let effects =
                    lekalo_core::effects::build(&compiled.project).map_err(DomainResult::invalid);
                (graph, effects)
            }
            Err(err) => (Err(err.clone()), Err(err.clone())),
        };
        let approx_bytes = fp
            .total_bytes
            .saturating_mul(4)
            .saturating_add(canonical_model_bytes.len().saturating_mul(2))
            .saturating_add(4096);
        let project = Arc::new(CachedProject {
            fingerprint: fp.digest.clone(),
            model,
            canonical_model_bytes,
            model_digest,
            compilation,
            graph,
            effects,
            approx_bytes,
        });
        // Re-verify the live fingerprint before caching so a concurrent edit
        // during compilation can never poison the cache under the old digest.
        if fingerprint_project_inputs(selection)
            .is_ok_and(|after| after.root == fp.root && after.digest == fp.digest)
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(
                fp.root,
                Arc::clone(&project),
                self.max_projects,
                self.max_bytes,
            );
        }
        Ok(project)
    }
}
