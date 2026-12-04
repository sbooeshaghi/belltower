//! Per-server cache of public route metadata shared by the model lists and detail pages.
use bt_core::{ConnectionId, ModelEndpoint};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::OnceCell;

type Slot = Arc<OnceCell<Vec<ModelEndpoint>>>;
type Key = (ConnectionId, String);

#[derive(Default)]
pub(super) struct EndpointCache(Mutex<HashMap<Key, (Instant, Slot)>>);

impl EndpointCache {
    // Each model has a separate slot, so concurrent clients share one discovery request.
    pub(super) fn slot(&self, connection: &ConnectionId, model: &str) -> Slot {
        let now = Instant::now();
        let mut entries = self.0.lock().expect("endpoint cache lock");
        entries.retain(|_, (created, _)| now.duration_since(*created) < Duration::from_secs(300));
        let key = (connection.clone(), model.to_owned());
        if let Some((_, slot)) = entries.get(&key) {
            return Arc::clone(slot);
        }
        let slot = Slot::default();
        if entries.len() < 1024 {
            entries.insert(key, (now, Arc::clone(&slot)));
        }
        slot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
