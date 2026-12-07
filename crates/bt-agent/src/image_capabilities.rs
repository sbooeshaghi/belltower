//! Last advertised image input support, scoped to one configured connection and model.
use bt_core::{ConnectionId, ConnectionModelOption, Result};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct ImageCapabilities {
    known: Mutex<HashMap<(ConnectionId, String), (Instant, bool)>>,
}

impl ImageCapabilities {
    pub fn observe(&self, connection: &ConnectionId, options: &[ConnectionModelOption]) {
        let mut known = self.known.lock().unwrap_or_else(|error| error.into_inner());
        for option in options {
            if let Some(details) = &option.details
                && !details.input_modalities.is_empty()
            {
                let accepts = details.input_modalities.iter().any(|m| m == "image");
                known.insert(
                    (connection.clone(), option.model_id.clone()),
                    (Instant::now(), accepts),
                );
            }
        }
    }

    pub(crate) async fn accepts(
        &self,
        connection: &ConnectionId,
        model: &str,
        discovery: impl std::future::Future<Output = Result<Vec<ConnectionModelOption>>>,
    ) -> bool {
        let key = (connection.clone(), model.to_owned());
        let lookup = || {
            self.known
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&key)
                .copied()
        };
        if let Some((stamp, accepts)) = lookup()
            && stamp.elapsed() < Duration::from_secs(300)
        {
            return accepts;
        }
        if let Ok(options) = discovery.await {
            self.observe(connection, &options);
        }
        // Some local and native endpoints serve images without publishing modalities.
        lookup().is_none_or(|(_, accepts)| accepts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bt_core::{BelltowerError, ModelCatalogDetails};

    #[tokio::test]
    async fn an_outage_keeps_last_known_modalities_for_the_same_connection() {
        let caps = ImageCapabilities::default();
        let first = ConnectionId::new("one");
        let second = ConnectionId::new("two");
        let mut model = ConnectionModelOption::discovered("model".to_string());
        model.details = Some(ModelCatalogDetails {
            alias_target: None,
            reasoning: false,
            reasoning_coverage: None,
            input_usd_per_token: None,
            output_usd_per_token: None,
            input_modalities: vec!["text".into()],
            output_modalities: vec![],
            context_tokens: None,
        });
        let outage = || async {
            Err(BelltowerError::Provider(
                "model discovery returned 503".into(),
            ))
        };
        assert!(
            !caps
                .accepts(&first, "model", async { Ok(vec![model.clone()]) })
                .await
        );
        // Force the refresh path without sleeping.
        caps.known
            .lock()
            .unwrap()
            .get_mut(&(first.clone(), "model".into()))
            .unwrap()
            .0 -= Duration::from_secs(301);
        assert!(!caps.accepts(&first, "model", outage()).await);
        assert!(caps.accepts(&second, "model", outage()).await);
        model
            .details
            .as_mut()
            .unwrap()
            .input_modalities
            .push("image".into());
        assert!(
            caps.accepts(&first, "model", async { Ok(vec![model]) })
                .await
        );
    }
}
