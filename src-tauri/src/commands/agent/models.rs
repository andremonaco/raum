//! `list_harness_models` — discover available models for a harness so the
//! cross-review picker can show real choices instead of a hardcoded table.
//!
//! Discovery is non-trivial (Claude Code scans its binary, Codex parses a
//! JSON cache, OpenCode shells out), so nobody waits for it twice: every
//! harness is discovered once in the background at launch, and from then on
//! a caller gets the cached list at once. A list older than [`CACHE_TTL`] is
//! still returned and renewed in the background for the next caller. A
//! discovery that finds nothing (binary gone for a moment, a timeout) never
//! replaces a list that had models. There is nothing for the user to refresh.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use raum_core::AgentKind;
use raum_core::harness::{HarnessModel, list_models};

use crate::state::AppHandleState;

/// Age after which a cached list is renewed in the background.
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// The harnesses whose models raum offers.
const KINDS: [AgentKind; 3] = [AgentKind::ClaudeCode, AgentKind::Codex, AgentKind::OpenCode];

struct Entry {
    kind: AgentKind,
    at: Instant,
    models: Vec<HarnessModel>,
}

#[derive(Default)]
struct Inner {
    entries: Vec<Entry>,
    /// Harnesses a background discovery is running for.
    renewing: Vec<AgentKind>,
}

#[derive(Default)]
pub struct ModelsCache {
    inner: Mutex<Inner>,
}

impl ModelsCache {
    /// The cached list of `kind` and whether it is due for renewal.
    fn get(&self, kind: AgentKind) -> Option<(Vec<HarnessModel>, bool)> {
        let guard = self.inner.lock().ok()?;
        guard
            .entries
            .iter()
            .find(|entry| entry.kind == kind)
            .map(|entry| (entry.models.clone(), entry.at.elapsed() >= CACHE_TTL))
    }

    /// Store what a discovery found and return the list now cached. An empty
    /// result keeps the models known before it.
    fn put(&self, kind: AgentKind, models: Vec<HarnessModel>) -> Vec<HarnessModel> {
        let Ok(mut guard) = self.inner.lock() else {
            return models;
        };
        let at = Instant::now();
        if let Some(entry) = guard.entries.iter_mut().find(|entry| entry.kind == kind) {
            entry.at = at;
            if !models.is_empty() {
                entry.models = models;
            }
            return entry.models.clone();
        }
        guard.entries.push(Entry {
            kind,
            at,
            models: models.clone(),
        });
        models
    }

    /// Claim the background renewal of `kind`; false when one is running.
    fn begin_renewal(&self, kind: AgentKind) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if guard.renewing.contains(&kind) {
            return false;
        }
        guard.renewing.push(kind);
        true
    }

    fn end_renewal(&self, kind: AgentKind) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.renewing.retain(|k| *k != kind);
        }
    }

    /// Discover `kind` in the background, unless that is already happening.
    fn renew(self: &Arc<Self>, kind: AgentKind) {
        if !self.begin_renewal(kind) {
            return;
        }
        let cache = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let models = list_models(kind).await;
            cache.put(kind, models);
            cache.end_renewal(kind);
        });
    }

    /// Discover every harness's models in the background (app launch), so
    /// the first picker opens on a filled cache.
    pub fn warm(self: &Arc<Self>) {
        for kind in KINDS {
            self.renew(kind);
        }
    }
}

#[tauri::command]
pub async fn list_harness_models(
    state: tauri::State<'_, AppHandleState>,
    kind: AgentKind,
) -> Result<Vec<HarnessModel>, String> {
    let cache = &state.models_cache;
    if let Some((models, due)) = cache.get(kind) {
        if due {
            cache.renew(kind);
        }
        // An empty list is worth one more look while the caller waits: the
        // harness may have been installed since.
        if !models.is_empty() {
            return Ok(models);
        }
    }
    let models = list_models(kind).await;
    Ok(cache.put(kind, models))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str) -> HarnessModel {
        HarnessModel {
            id: id.to_string(),
            label: id.to_string(),
            supported_efforts: Vec::new(),
            default_effort: None,
        }
    }

    #[test]
    fn an_empty_discovery_keeps_the_models_known_before() {
        let cache = ModelsCache::default();
        assert!(cache.get(AgentKind::Codex).is_none());
        assert_eq!(
            cache.put(AgentKind::Codex, vec![model("a")]),
            vec![model("a")]
        );
        assert_eq!(cache.put(AgentKind::Codex, Vec::new()), vec![model("a")]);
        assert_eq!(
            cache.put(AgentKind::Codex, vec![model("b")]),
            vec![model("b")]
        );
        let (models, due) = cache.get(AgentKind::Codex).expect("cached");
        assert_eq!(models, vec![model("b")]);
        assert!(!due, "a fresh list is not renewed");
        assert!(
            cache.get(AgentKind::OpenCode).is_none(),
            "one list per harness"
        );
    }

    #[test]
    fn one_background_renewal_per_harness_at_a_time() {
        let cache = ModelsCache::default();
        assert!(cache.begin_renewal(AgentKind::Codex));
        assert!(!cache.begin_renewal(AgentKind::Codex));
        assert!(cache.begin_renewal(AgentKind::OpenCode));
        cache.end_renewal(AgentKind::Codex);
        assert!(cache.begin_renewal(AgentKind::Codex));
    }
}
