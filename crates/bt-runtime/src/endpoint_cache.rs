//! Serving-route catalog shared by the picker, context preparation and maintenance calls.
use bt_core::{ConnectionId, ModelEndpoint};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::OnceCell;

#[derive(Default)]
struct CatalogSnapshot {
    rows: OnceCell<Vec<ModelEndpoint>>,
    issued_to_picker: AtomicBool,
}
type Slot = Arc<CatalogSnapshot>;
type Key = (ConnectionId, String);
const TTL: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct EndpointCache(Mutex<HashMap<Key, (Instant, Slot)>>);

impl EndpointCache {
    /// Compare the picker echo with the exact catalog record served by this process.
    /// A selection never triggers discovery or borrows a policy from another route.
    pub fn issued_policy(
        &self,
        connection: &ConnectionId,
        model: &str,
        tag: &str,
        policy: &bt_core::EndpointRetentionPolicy,
    ) -> bool {
        self.cached_slot(connection, model).is_some_and(|slot| {
            slot.issued_to_picker.load(Ordering::Acquire)
                && slot.rows.get().is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row.tag.as_deref() == Some(tag)
                            && row.retention_policy.as_ref() == Some(policy)
                    })
                })
        })
    }

    fn cached_slot(&self, connection: &ConnectionId, model: &str) -> Option<Slot> {
        self.0
            .lock()
            .expect("endpoint cache lock")
            .get(&(connection.clone(), model.to_owned()))
            .filter(|(created, _)| created.elapsed() < TTL)
            .map(|(_, slot)| Arc::clone(slot))
    }

    pub(crate) fn cached_endpoint(
        &self,
        connection: &ConnectionId,
        model: &str,
        tag: &str,
    ) -> Option<ModelEndpoint> {
        let slot = self.cached_slot(connection, model)?;
        slot.rows
            .get()?
            .iter()
            .find(|row| row.tag.as_deref() == Some(tag))
            .cloned()
    }

    /// A runtime lookup can populate this same snapshot. Only returning the
    /// catalog to the picker makes its retention disclosures eligible for echo.
    pub async fn picker_endpoints<F>(
        &self,
        connection: &ConnectionId,
        model: &str,
        fetch: impl FnOnce() -> F,
    ) -> bt_core::Result<Vec<ModelEndpoint>>
    where
        F: Future<Output = bt_core::Result<Vec<ModelEndpoint>>>,
    {
        let slot = self.slot(connection, model);
        let rows = slot.rows.get_or_try_init(fetch).await?;
        slot.issued_to_picker.store(true, Ordering::Release);
        Ok(rows.clone())
    }

    /// Fetch a cold picker entry, or reuse a recent one, before a pinned turn.
    /// Missing metadata leaves the model's ordinary fallback in effect.
    pub(crate) async fn selected_endpoint(
        &self,
        provider: &dyn bt_core::traits::Provider,
        connection: &ConnectionId,
        model: &str,
        tag: Option<&str>,
    ) -> Option<ModelEndpoint> {
        let tag = tag?;
        let slot = self.slot(connection, model);
        let lookup = slot
            .rows
            .get_or_try_init(|| provider.model_endpoints(model));
        let rows = tokio::time::timeout(Duration::from_secs(3), lookup)
            .await
            .ok()?
            .ok()?;
        rows.iter()
            .find(|row| row.tag.as_deref() == Some(tag))
            .cloned()
    }

    // Each model has a separate slot, so concurrent clients share one discovery request.
    fn slot(&self, connection: &ConnectionId, model: &str) -> Slot {
        let now = Instant::now();
        let mut entries = self.0.lock().expect("endpoint cache lock");
        entries.retain(|_, (created, _)| now.duration_since(*created) < TTL);
        let key = (connection.clone(), model.to_owned());
        if let Some((_, slot)) = entries.get(&key) {
            return Arc::clone(slot);
        }
        let slot = Slot::default();
        // Every issued row must remain available for a subsequent picker echo,
        // including when a busy server has filled the cache.
        if entries.len() >= 1024
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, (created, _))| *created)
                .map(|(key, _)| key.clone())
        {
            entries.remove(&oldest);
        }
        entries.insert(key, (now, Arc::clone(&slot)));
        slot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn issued_policy_requires_the_exact_catalog_row_returned_to_the_picker() {
        let cache = EndpointCache::default();
        let connection = ConnectionId::new("openrouter");
        let policy = bt_core::EndpointRetentionPolicy {
            kind: bt_core::EndpointRetentionKind::Unknown,
            source_url: "https://example.test/catalog".into(),
            checked_at: "2026-12-07T10:00:00Z".into(),
        };
        let endpoint = serde_json::from_value(serde_json::json!({
            "provider": "P", "tag": "p/tier", "supported_parameters": [], "retention_policy": policy
        }))
        .unwrap();
        cache
            .slot(&connection, "model")
            .rows
            .set(vec![endpoint])
            .unwrap();
        assert!(!cache.issued_policy(&connection, "model", "p/tier", &policy));
        cache
            .picker_endpoints(&connection, "model", || async {
                panic!("catalog already cached")
            })
            .await
            .unwrap();
        assert!(cache.issued_policy(&connection, "model", "p/tier", &policy));
        assert!(!cache.issued_policy(&connection, "alias", "p/tier", &policy));
        assert!(!cache.issued_policy(&connection, "model", "p/other", &policy));
        assert!(!cache.issued_policy(&ConnectionId::new("other"), "model", "p/tier", &policy));
        let mut changed = policy.clone();
        changed.kind = bt_core::EndpointRetentionKind::ZeroRetention;
        assert!(!cache.issued_policy(&connection, "model", "p/tier", &changed));
        changed = policy.clone();
        changed.checked_at = "2026-12-07T12:00:00Z".into();
        assert!(!cache.issued_policy(&connection, "model", "p/tier", &changed));
        let key = (connection.clone(), "model".to_owned());
        cache.0.lock().unwrap().get_mut(&key).unwrap().0 -= TTL;
        assert!(!cache.issued_policy(&connection, "model", "p/tier", &policy));
    }

    #[test]
    fn slots_are_shared_only_for_one_connection_model_and_ttl() {
        let cache = EndpointCache::default();
        let first = ConnectionId::new("first");
        let second = ConnectionId::new("second");
        let slot = cache.slot(&first, "a");
        assert!(Arc::ptr_eq(&slot, &cache.slot(&first, "a")));
        assert!(!Arc::ptr_eq(&slot, &cache.slot(&second, "a")));
        assert!(!Arc::ptr_eq(&slot, &cache.slot(&first, "b")));
        let key = (first.clone(), "a".to_owned());
        cache.0.lock().unwrap().get_mut(&key).unwrap().0 -= Duration::from_secs(301);
        assert!(!Arc::ptr_eq(&slot, &cache.slot(&first, "a")));
    }
}
