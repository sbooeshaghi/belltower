use bt_core::{BelltowerConfig, ConnectionDescriptor, ConnectionId};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct ConnectionRegistry {
    connections: BTreeMap<ConnectionId, ConnectionDescriptor>,
    follow_account: bool,
}

impl ConnectionRegistry {
    #[must_use]
    pub fn from_config(config: &BelltowerConfig) -> Self {
        Self {
            follow_account: false,
            connections: config
                .connections
                .iter()
                .cloned()
                .map(|descriptor| (descriptor.id.clone(), descriptor))
                .collect(),
        }
    }

    pub(crate) fn follow_account(&mut self) {
        self.follow_account = true;
        self.connections.retain(|_, c| !c.account_only());
    }

    fn account_models(&self) -> impl Iterator<Item = ConnectionDescriptor> + '_ {
        self.follow_account
            .then(bt_core::account_models)
            .into_iter()
            .flatten()
            .filter(|c| {
                !self
                    .connections
                    .keys()
                    .any(|id| id.0.eq_ignore_ascii_case(&c.id.0))
            })
    }

    #[must_use]
    pub fn all(&self) -> Vec<ConnectionDescriptor> {
        self.connections
            .values()
            .cloned()
            .chain(self.account_models())
            .collect()
    }

    #[must_use]
    pub fn get(&self, id: &ConnectionId) -> Option<ConnectionDescriptor> {
        self.connections
            .get(id)
            .cloned()
            .or_else(|| self.account_models().find(|c| &c.id == id))
    }
}
