use super::CredentialStore;
use crate::{
    AuthStoreFile, CredentialInput, ResolvedCredential, StoredCredential,
    describe_stored_secret_source,
};
use bt_core::{
    BelltowerError, Credentials, DetectionResult, Result, auth_store_path, traits::AuthStore,
};
use fs2::FileExt;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FileStore {
    path: PathBuf,
}

impl Default for FileStore {
    fn default() -> Self {
        Self::new(auth_store_path().into_std_path_buf())
    }
}

impl FileStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get_credentials_sync(&self, provider: &str) -> Result<Option<Credentials>> {
        self.with_locked_store(false, |store| Ok(store.providers.get(provider).cloned()))
            .map(|credential| {
                credential.map(|credential| Credentials {
                    provider: provider.to_owned(),
                    kind: credential.kind,
                    secret: credential.secret,
                    refresh_secret: credential.refresh_secret,
                    metadata: credential.metadata,
                })
            })
    }

    pub fn store_credentials_sync(&self, provider: &str, credentials: Credentials) -> Result<()> {
        self.store_entry_sync(provider, StoredCredential::from(credentials))
    }

    pub(crate) fn store_credential_input_sync(
        &self,
        provider: &str,
        input: CredentialInput,
    ) -> Result<()> {
        self.store_entry_sync(provider, StoredCredential::from_input(input))
    }

    pub fn clear_credentials_sync(&self, provider: &str) -> Result<bool> {
        self.with_locked_store(true, |store| Ok(store.providers.remove(provider).is_some()))
    }

    pub fn detect_credentials_sync(&self, provider: &str) -> Result<DetectionResult> {
        let found =
            self.with_locked_store(false, |store| Ok(store.providers.contains_key(provider)))?;
        let sources = if found {
            vec![self.label()]
        } else {
            Vec::new()
        };
        Ok(DetectionResult {
            provider: provider.to_owned(),
            found,
            sources,
        })
    }

    pub(crate) fn with_locked_store<T>(
        &self,
        write_back: bool,
        mutator: impl FnOnce(&mut AuthStoreFile) -> Result<T>,
    ) -> Result<T> {
        // Controllers can link this name to the shared installation store before
        // its first save. Lock and replace the target, preserving the link.
        let path = if write_back {
            write_target(&self.path)?
        } else {
            self.path.clone()
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // The data inode is replaced on commit. Serialize read-modify-write operations
        // on a stable sibling so concurrent CLI and Settings processes retain every entry.
        let _lock = if write_back {
            Some(exclusive_lock(&path.with_added_extension("lock"))?)
        } else {
            None
        };
        let mut store = match fs::read_to_string(&path) {
            Ok(raw) => parse_store(raw.trim())?,
            Err(error) if error.kind() == ErrorKind::NotFound => AuthStoreFile::default(),
            Err(error) => return Err(error.into()),
        };
        let result = mutator(&mut store)?;
        if write_back {
            let mut next = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(&mut next, &store)
                .map_err(|error| BelltowerError::Auth(error.to_string()))?;
            next.write_all(b"\n")?;
            next.as_file().sync_all()?;
            next.persist(&path).map_err(|error| error.error)?;
            #[cfg(unix)]
            File::open(parent)?.sync_all()?;
        }
        Ok(result)
    }

    fn store_entry_sync(&self, provider: &str, credential: StoredCredential) -> Result<()> {
        self.with_locked_store(true, |store| {
            store.providers.insert(provider.to_owned(), credential);
            Ok(())
        })
    }
}

impl CredentialStore for FileStore {
    fn load(&self, connection_id: &str) -> Result<Option<ResolvedCredential>> {
        let Some(stored) = self.with_locked_store(false, |store| {
            Ok(store.providers.get(connection_id).cloned())
        })?
        else {
            return Ok(None);
        };

        let Some(secret) = stored.resolve_secret()? else {
            return Ok(None);
        };

        Ok(Some(ResolvedCredential {
            provider: connection_id.to_owned(),
            kind: stored.kind,
            source: format!(
                "auth store ({}, {})",
                self.path.display(),
                describe_stored_secret_source(stored.source.as_ref(), &stored.secret)
            ),
            tried_sources: Vec::new(),
            secret,
            refresh_secret: stored.refresh_secret,
            metadata: stored.metadata,
        }))
    }

    fn store(&self, connection_id: &str, credentials: Credentials) -> Result<()> {
        self.store_credentials_sync(connection_id, credentials)
    }

    fn delete(&self, connection_id: &str) -> Result<bool> {
        self.clear_credentials_sync(connection_id)
    }

    fn list(&self) -> Result<Vec<String>> {
        self.with_locked_store(false, |store| Ok(store.providers.keys().cloned().collect()))
    }

    fn label(&self) -> String {
        format!("auth store ({})", self.path.display())
    }

    fn location(&self) -> Option<PathBuf> {
        Some(self.path.clone())
    }
}

impl AuthStore for FileStore {
    fn get_credentials(
        &self,
        provider: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<Credentials>>> + Send + '_>>
    {
        let provider = provider.to_owned();
        Box::pin(async move { self.get_credentials_sync(&provider) })
    }

    fn store_credentials(
        &self,
        provider: &str,
        credentials: Credentials,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + '_>> {
        let provider = provider.to_owned();
        Box::pin(async move { self.store_credentials_sync(&provider, credentials) })
    }

    fn clear_credentials(
        &self,
        provider: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + '_>> {
        let provider = provider.to_owned();
        Box::pin(async move {
            self.clear_credentials_sync(&provider)?;
            Ok(())
        })
    }

    fn detect_credentials(
        &self,
        provider: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<DetectionResult>> + Send + '_>>
    {
        let provider = provider.to_owned();
        Box::pin(async move { self.detect_credentials_sync(&provider) })
    }
}

// canonicalize requires the final file to exist. Following each final component
// also preserves ordinary OS resolution of symlinks in parent directories.
fn write_target(path: &Path) -> Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_symlink() => {
                let target = fs::read_link(&path)?;
                path.pop();
                path.push(target);
            }
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(error.into()),
        }
    }
    Err(BelltowerError::Auth(
        "too many symbolic links in credential store path".into(),
    ))
}

pub(super) fn exclusive_lock(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    FileExt::lock_exclusive(&file)?;
    Ok(file)
}

fn parse_store(raw: &str) -> Result<AuthStoreFile> {
    if raw.is_empty() {
        return Ok(AuthStoreFile::default());
    }
    serde_json::from_str(raw).map_err(|error| BelltowerError::Auth(error.to_string()))
}
