//! A private desktop server does background discovery throughout its lifetime.
//! Only an explicit unlock may prompt for an existing key. The CLI stays interactive.
use super::{INDEX_ACCOUNT, KeychainStore, keyring_error};
use bt_core::{BelltowerError, Result};
use core_foundation::{base::TCFType, propertylist};
use keyring::Error as KeyringError;
use security_framework::{
    base::Error,
    item::{ItemClass, ItemSearchOptions, Limit, SearchResult},
    os::macos::keychain::{SecKeychain, SecPreferencesDomain},
};
use std::{collections::HashMap, sync::Mutex};
use zeroize::Zeroizing;

const NOT_FOUND: i32 = -25300;
const INTERACTION_NOT_ALLOWED: i32 = -25308;
const AUTH_FAILED: i32 = -25293;

// With UI disabled, the file-based login Keychain can report errSecAuthFailed
// for another application's item. Never interpret an interactive denial this way.
fn needs_consent(error: &KeyringError) -> bool {
    matches!(error, KeyringError::PlatformFailure(e) if e.downcast_ref::<Error>()
        .is_some_and(|e| matches!(e.code(), INTERACTION_NOT_ALLOWED | AUTH_FAILED)))
}

enum Access {
    Locked,
    Granted {
        attributes: Vec<u8>,
        password: Zeroizing<String>,
    },
}

// Security.framework's interaction switch is process-wide. Serialize reads AND
// mutations, including across separately constructed readiness resolvers.
type Accounts = HashMap<(String, String), Access>;
static DESKTOP: Mutex<Option<Accounts>> = Mutex::new(None);

// A silent read needs consent. Only an explicit unlock of this exact item
// can satisfy it. An absent or unverifiable item invalidates any prior grant.
fn gated_password(
    state: &mut Accounts,
    key: (String, String),
    current_attributes: impl FnOnce() -> Result<Vec<u8>>,
) -> Option<String> {
    if let Some(Access::Granted {
        attributes,
        password,
    }) = state.get(&key)
        && current_attributes().as_ref().ok() == Some(attributes)
    {
        return Some(password.to_string());
    }
    state.insert(key, Access::Locked);
    None
}

fn auth(error: impl std::fmt::Display) -> BelltowerError {
    BelltowerError::Auth(error.to_string())
}

fn quiet() -> Result<Option<impl Drop>> {
    SecKeychain::user_interaction_allowed()
        .map_err(auth)?
        .then(SecKeychain::disable_user_interaction)
        .transpose()
        .map_err(auth)
}

fn query(service: &str) -> Result<ItemSearchOptions> {
    let mut query = ItemSearchOptions::new();
    query
        .class(ItemClass::generic_password())
        .service(service)
        .keychains(&[SecKeychain::default_for_domain(SecPreferencesDomain::User).map_err(auth)?]);
    Ok(query)
}

// Compare the item's identity and modification attributes, never its data.
// A grant for one version must not survive a CLI edit or Keychain deletion.
fn attributes(service: &str, account: &str) -> Result<Vec<u8>> {
    let mut rows = query(service)?
        .account(account)
        .load_attributes(true)
        .search()
        .map_err(auth)?;
    let Some(SearchResult::Dict(row)) = rows.pop() else {
        return Err(auth("Keychain item not found"));
    };
    let bytes = propertylist::create_data(
        row.as_CFTypeRef(),
        propertylist::kCFPropertyListBinaryFormat_v1_0,
    )
    .map_err(|_| auth("Cannot verify Keychain item"))?;
    Ok(bytes.bytes().to_vec())
}

impl KeychainStore {
    pub fn begin_desktop_session() {
        DESKTOP.lock().unwrap().get_or_insert_default();
    }

    fn account_key(&self, account: &str) -> (String, String) {
        (self.service.clone(), account.to_owned())
    }

    pub fn needs_unlock(&self, account: &str) -> bool {
        DESKTOP.lock().unwrap().as_ref().is_some_and(|state| {
            matches!(state.get(&self.account_key(account)), Some(Access::Locked))
        })
    }

    pub fn unlock(&self, account: &str) -> Result<()> {
        let mut session = DESKTOP.lock().map_err(auth)?;
        let state = session
            .as_mut()
            .ok_or_else(|| auth("Open the private desktop app to unlock a key"))?;
        let key = self.account_key(account);
        if !matches!(state.get(&key), Some(Access::Locked)) {
            return Err(auth("This provider has no locked key"));
        }
        let before = attributes(&self.service, account)?;
        let password = Zeroizing::new(self.entry(account)?.get_password().map_err(keyring_error)?);
        if attributes(&self.service, account)? != before {
            return Err(auth("The Keychain item changed. Try again."));
        }
        state.insert(
            key,
            Access::Granted {
                attributes: before,
                password,
            },
        );
        Ok(())
    }

    pub(super) fn read_password(&self, account: &str) -> Result<Option<String>> {
        let mut session = DESKTOP.lock().map_err(auth)?;
        let _quiet = session.as_ref().map(|_| quiet()).transpose()?;
        let key = self.account_key(account);
        let result = self.entry(account)?.get_password();
        if let Some(state) = session.as_mut() {
            if result.as_ref().is_err_and(needs_consent) {
                return Ok(gated_password(state, key, || {
                    attributes(&self.service, account)
                }));
            }
            state.remove(&key);
        }
        match result {
            Ok(raw) => Ok(Some(raw)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(keyring_error(error)),
        }
    }

    pub(super) fn change_password<T>(
        &self,
        account: &str,
        change: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let mut session = DESKTOP.lock().map_err(auth)?;
        if let Some(state) = session.as_mut() {
            state.remove(&self.account_key(account));
        }
        change()
    }

    pub(super) fn delete_password(&self, account: &str) -> Result<bool> {
        match query(&self.service)?.account(account).delete() {
            Ok(()) => Ok(true),
            Err(error) if error.code() == NOT_FOUND => Ok(false),
            Err(error) => Err(auth(error)),
        }
    }

    pub(super) fn accounts(&self) -> Result<Vec<String>> {
        let _lock = DESKTOP.lock().map_err(auth)?;
        let _quiet = quiet()?;
        let rows = match query(&self.service)?
            .limit(Limit::All)
            .load_attributes(true)
            .search()
        {
            Ok(rows) => rows,
            Err(error) if error.code() == NOT_FOUND => return Ok(vec![]),
            Err(error) => return Err(auth(error)),
        };
        let mut ids = Vec::new();
        for row in rows {
            let id = row
                .simplify_dict()
                .and_then(|mut fields| fields.remove("acct"))
                .ok_or_else(|| auth("Missing Keychain account"))?;
            if id != INDEX_ACCOUNT {
                ids.push(id);
            }
        }
        ids.sort();
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_reads_distinguish_consent_from_missing_or_unavailable_items() {
        let platform = |code| KeyringError::PlatformFailure(Box::new(Error::from_code(code)));
        assert!(needs_consent(&platform(-25293)));
        assert!(needs_consent(&platform(-25308)));
        assert!(!needs_consent(&platform(-25291)));
        assert!(!needs_consent(&KeyringError::NoEntry));
    }

    #[test]
    fn background_checks_only_reuse_the_granted_version_of_one_item() {
        let mut state = Accounts::new();
        let key = ("test".to_owned(), "model".to_owned());
        for _ in 0..3 {
            assert_eq!(
                gated_password(&mut state, key.clone(), || unreachable!()),
                None
            );
        }
        assert!(matches!(state[&key], Access::Locked));
        state.insert(
            key.clone(),
            Access::Granted {
                attributes: vec![42],
                password: Zeroizing::new("fixture".to_owned()),
            },
        );
        for _ in 0..3 {
            assert_eq!(
                gated_password(&mut state, key.clone(), || Ok(vec![42])).as_deref(),
                Some("fixture")
            );
        }
        let other = (key.0.clone(), "search".to_owned());
        assert_eq!(gated_password(&mut state, other, || unreachable!()), None);
        assert_eq!(
            gated_password(&mut state, key.clone(), || Ok(vec![43])),
            None
        );
        assert_eq!(gated_password(&mut state, key, || unreachable!()), None);
    }

    #[test]
    #[ignore = "creates and deletes one temporary item in the macOS login Keychain"]
    fn native_desktop_keychain_metadata_and_unlock() {
        use std::time::{SystemTime, UNIX_EPOCH};

        struct Fixture(keyring::Entry);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = self.0.delete_credential();
            }
        }

        let _silent = quiet().unwrap();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let store = KeychainStore::new(format!("belltower.test.{}.{nonce}", std::process::id()));
        let account = "test-model";
        assert!(store.accounts().unwrap().is_empty());
        let entry = store.entry(account).unwrap();
        entry.set_password("fixture").unwrap();
        let _item = Fixture(entry);
        assert_eq!(store.accounts().unwrap(), [account]);
        let version = attributes(store.service(), account).unwrap();
        assert_eq!(attributes(store.service(), account).unwrap(), version);
        KeychainStore::begin_desktop_session();
        assert!(store.unlock(account).is_err());
        DESKTOP
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .insert(store.account_key(account), Access::Locked);
        store.unlock(account).unwrap();
        assert!(!store.needs_unlock(account));
        assert_eq!(
            store.read_password(account).unwrap().as_deref(),
            Some("fixture")
        );
        assert!(
            store
                .change_password(account, || store.delete_password(account))
                .unwrap()
        );
        assert_eq!(store.read_password(account).unwrap(), None);
        assert!(store.accounts().unwrap().is_empty());
    }
}
