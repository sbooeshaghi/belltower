use super::{CredentialStore, resolved_from_credentials};
use bt_core::{BelltowerError, Credentials, Result};
use keyring::{Entry, Error as KeyringError};
#[cfg(not(target_os = "macos"))]
use std::collections::BTreeSet;
#[cfg(target_os = "macos")]
mod macos;
use std::path::PathBuf;

const SERVICE_NAME: &str = "belltower";
const INDEX_ACCOUNT: &str = "__index__";

#[derive(Clone, Debug)]
pub struct KeychainStore {
    service: String,
}

impl Default for KeychainStore {
    fn default() -> Self {
        match crate::account::active() {
            Some(identity) => Self::new(format!("{SERVICE_NAME}.{}", identity.profile)),
            None => Self::new(SERVICE_NAME),
        }
    }
}

impl KeychainStore {
    #[must_use]
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, connection_id: &str) -> Result<Entry> {
        // Without an OS backend keyring silently uses a process-local mock.
        if !cfg!(any(target_os = "macos", windows)) {
            return Err(BelltowerError::Unsupported(
                "native keychain is unavailable on this platform".to_owned(),
            ));
        }
        Entry::new(&self.service, connection_id).map_err(keyring_error)
    }

    fn lock_index(&self) -> Result<std::fs::File> {
        // The native keychain is shared by the OS account even when installations
        // select different config roots. Its index needs a common writer lock.
        let home = std::env::home_dir()
            .ok_or_else(|| BelltowerError::Auth("no keychain lock directory".into()))?;
        super::file::exclusive_lock(&home.join(".config/belltower/keychain-index.lock"))
    }

    #[cfg(not(target_os = "macos"))]
    fn index_entry(&self) -> Result<Entry> {
        self.entry(INDEX_ACCOUNT)
    }

    #[cfg(not(target_os = "macos"))]
    fn load_index(&self) -> Result<BTreeSet<String>> {
        match self.index_entry()?.get_password() {
            Ok(value) => serde_json::from_str::<Vec<String>>(&value)
                .map(BTreeSet::from_iter)
                .map_err(|error| BelltowerError::Auth(error.to_string())),
            Err(KeyringError::NoEntry) => Ok(BTreeSet::new()),
            Err(error) => Err(keyring_error(error)),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn store_index(&self, index: &BTreeSet<String>) -> Result<()> {
        let entry = self.index_entry()?;
        if index.is_empty() {
            match entry.delete_credential() {
                Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
                Err(error) => Err(keyring_error(error)),
            }
        } else {
            let encoded = serde_json::to_string(&index.iter().cloned().collect::<Vec<_>>())
                .map_err(|error| BelltowerError::Auth(error.to_string()))?;
            entry.set_password(&encoded).map_err(keyring_error)
        }
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }
}

impl CredentialStore for KeychainStore {
    fn load(&self, connection_id: &str) -> Result<Option<crate::ResolvedCredential>> {
        #[cfg(target_os = "macos")]
        let Some(raw) = self.read_password(connection_id)? else {
            return Ok(None);
        };
        #[cfg(not(target_os = "macos"))]
        let raw = match self.entry(connection_id)?.get_password() {
            Ok(raw) => raw,
            Err(KeyringError::NoEntry) => return Ok(None),
            Err(error) => return Err(keyring_error(error)),
        };
        let credentials = serde_json::from_str::<Credentials>(&raw)
            .map_err(|error| BelltowerError::Auth(error.to_string()))?;
        Ok(Some(resolved_from_credentials(
            connection_id,
            format!(
                "keychain (service {}, account {})",
                self.service, connection_id
            ),
            credentials,
        )))
    }

    fn store(&self, connection_id: &str, credentials: Credentials) -> Result<()> {
        let encoded = serde_json::to_string(&credentials)
            .map_err(|error| BelltowerError::Auth(error.to_string()))?;
        let _lock = self.lock_index()?;
        let entry = self.entry(connection_id)?;
        #[cfg(target_os = "macos")]
        return self.change_password(connection_id, || {
            entry.set_password(&encoded).map_err(keyring_error)
        });
        #[cfg(not(target_os = "macos"))]
        {
            let mut index = self.load_index()?;
            // Index first so interruption cannot orphan a newly written secret.
            let added = index.insert(connection_id.to_owned());
            if added {
                self.store_index(&index)?;
            }
            if let Err(error) = entry.set_password(&encoded) {
                if added {
                    index.remove(connection_id);
                    self.store_index(&index)?;
                }
                return Err(keyring_error(error));
            }
            Ok(())
        }
    }

    fn delete(&self, connection_id: &str) -> Result<bool> {
        let _lock = self.lock_index()?;
        #[cfg(target_os = "macos")]
        return self.change_password(connection_id, || self.delete_password(connection_id));
        #[cfg(not(target_os = "macos"))]
        {
            let entry = self.entry(connection_id)?;
            let deleted = match entry.delete_credential() {
                Ok(()) => true,
                Err(KeyringError::NoEntry) => false,
                Err(error) => return Err(keyring_error(error)),
            };
            let mut index = self.load_index()?;
            index.remove(connection_id);
            self.store_index(&index)?;
            Ok(deleted)
        }
    }

    fn list(&self) -> Result<Vec<String>> {
        #[cfg(target_os = "macos")]
        return self.accounts();
        #[cfg(not(target_os = "macos"))]
        Ok(self.load_index()?.into_iter().collect())
    }

    fn label(&self) -> String {
        format!("keychain (service {})", self.service)
    }

    fn location(&self) -> Option<PathBuf> {
        None
    }
}

fn keyring_error(error: KeyringError) -> BelltowerError {
    BelltowerError::Auth(error.to_string())
}
