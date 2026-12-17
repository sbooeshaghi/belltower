use super::{CredentialStore, EphemeralStore, FileStore};
use crate::CredentialInput;
use bt_core::{Credentials, Result};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct AutoStore {
    ephemeral: Arc<dyn CredentialStore>,
    file: Arc<dyn CredentialStore>,
    #[cfg(feature = "keychain-backend")]
    keychain: Arc<dyn CredentialStore>,
}

impl Default for AutoStore {
    fn default() -> Self {
        Self::new(FileStore::default())
    }
}

impl AutoStore {
    #[must_use]
    pub fn new(file: FileStore) -> Self {
        #[cfg(feature = "keychain-backend")]
        {
            Self::with_backends(
                Arc::new(EphemeralStore),
                Arc::new(super::KeychainStore::default()),
                Arc::new(file),
            )
        }

        #[cfg(not(feature = "keychain-backend"))]
        {
            Self::with_backends(Arc::new(EphemeralStore), Arc::new(file))
        }
    }

    #[cfg(feature = "keychain-backend")]
    #[must_use]
    pub fn with_backends(
        ephemeral: Arc<dyn CredentialStore>,
        keychain: Arc<dyn CredentialStore>,
        file: Arc<dyn CredentialStore>,
    ) -> Self {
        Self {
            ephemeral,
            file,
            keychain,
        }
    }

    #[cfg(not(feature = "keychain-backend"))]
    #[must_use]
    pub fn with_backends(
        ephemeral: Arc<dyn CredentialStore>,
        file: Arc<dyn CredentialStore>,
    ) -> Self {
        Self { ephemeral, file }
    }

    fn writer(&self, connection_id: &str) -> Result<&dyn CredentialStore> {
        #[cfg(feature = "keychain-backend")]
        if let Ok(entries) = self.keychain.list()
            && (entries.iter().any(|id| id == connection_id)
                || !self
                    .file
                    .list_stored()?
                    .iter()
                    .any(|id| id == connection_id))
        {
            return Ok(self.keychain.as_ref());
        }
        #[cfg(not(feature = "keychain-backend"))]
        let _ = connection_id;
        Ok(self.file.as_ref())
    }

    fn preferred_write_label(&self) -> String {
        #[cfg(feature = "keychain-backend")]
        if self.keychain.list().is_ok() {
            return self.keychain.label();
        }
        self.file.label()
    }
}

impl CredentialStore for AutoStore {
    fn load(&self, connection_id: &str) -> Result<Option<crate::ResolvedCredential>> {
        Ok(self
            .load_with_origin(connection_id)?
            .map(|(credential, _)| credential))
    }

    fn load_with_origin(
        &self,
        connection_id: &str,
    ) -> Result<Option<(crate::ResolvedCredential, bool)>> {
        let mut tried = vec![self.ephemeral.label()];
        if let Some(mut credential) = self.ephemeral.load(connection_id)? {
            credential.tried_sources = tried;
            return Ok(Some((credential, false)));
        }

        #[cfg(feature = "keychain-backend")]
        {
            let keychain_label = self.keychain.label();
            match self.keychain.load(connection_id) {
                Ok(Some(mut credential)) => {
                    tried.push(keychain_label);
                    credential.tried_sources = tried;
                    return Ok(Some((credential, true)));
                }
                Ok(None) => tried.push(keychain_label),
                Err(error) => tried.push(format!("{keychain_label} unavailable: {error}")),
            }
        }

        let file_label = self.file.label();
        let Some(mut credential) = self.file.load(connection_id)? else {
            return Ok(None);
        };
        tried.push(file_label);
        credential.tried_sources = tried;
        Ok(Some((credential, true)))
    }

    fn store(&self, connection_id: &str, credentials: Credentials) -> Result<()> {
        self.writer(connection_id)?
            .store(connection_id, credentials)
    }

    fn store_input(&self, connection_id: &str, input: CredentialInput) -> Result<()> {
        self.writer(connection_id)?
            .store_input(connection_id, input)
    }

    fn delete(&self, connection_id: &str) -> Result<bool> {
        let mut deleted = false;
        #[cfg(feature = "keychain-backend")]
        if self.keychain.list().is_ok() {
            deleted |= self.keychain.delete(connection_id)?;
        }
        deleted |= self.file.delete(connection_id)?;
        Ok(deleted)
    }

    fn list(&self) -> Result<Vec<String>> {
        let mut providers = BTreeSet::new();
        providers.extend(self.ephemeral.list()?);
        providers.extend(self.list_stored()?);
        Ok(providers.into_iter().collect())
    }

    fn list_stored(&self) -> Result<Vec<String>> {
        let mut providers = BTreeSet::new();
        #[cfg(feature = "keychain-backend")]
        if let Ok(entries) = self.keychain.list() {
            providers.extend(entries);
        }
        providers.extend(self.file.list()?);
        Ok(providers.into_iter().collect())
    }

    fn label(&self) -> String {
        format!("auto ({})", self.preferred_write_label())
    }

    fn location(&self) -> Option<PathBuf> {
        None
    }
}
