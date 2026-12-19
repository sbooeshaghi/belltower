//! OpenSci user sessions. Provider credentials and host enrollment are distinct.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bt_core::{BelltowerError, Result, installation_dir};
use fs2::FileExt;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

const PRODUCTION: &str = "https://opensci.chat";

fn auth(text: &str) -> BelltowerError {
    BelltowerError::Auth(text.into())
}

pub fn required() -> BelltowerError {
    BelltowerError::LoginRequired
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct Account {
    origin: Url,
    http: Client,
    directory: PathBuf,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Session {
    pub subject: String,
    #[serde(default, skip_serializing)]
    pub name: String,
    pub issuer: String,
    pub installation: String,
    access: String,
    refresh: String,
    expires: u64,
    #[serde(default, skip_serializing)]
    keys: Vec<crate::vault::Grant>,
    #[serde(default, skip_serializing)]
    other_keys: Vec<crate::vault::Grant>,
}

#[derive(PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub owner: String,
    pub profile: String,
    pub installation: String,
    pub subject: String,
}

static ACTIVE: std::sync::OnceLock<Identity> = std::sync::OnceLock::new();

pub fn active() -> Option<&'static Identity> {
    ACTIVE.get()
}

impl Session {
    pub fn profile(&self) -> String {
        let origin =
            std::env::var("BELLTOWER_ACCOUNT_ORIGIN").unwrap_or_else(|_| PRODUCTION.into());
        format!(
            "{:x}",
            Sha256::digest(format!(
                "{}\n{}",
                origin.trim_end_matches('/'),
                self.owner()
            ))
        )
    }

    pub fn activate(&self) -> Result<()> {
        if let Some(owner) = std::env::var_os("BELLTOWER_ACCOUNT_SUBJECT")
            && owner.to_str() != Some(self.subject.as_str())
        {
            return Err(auth("Sign in with the ORCID account that owns this host."));
        }
        let id = Identity {
            name: self.name.clone(),
            owner: self.owner(),
            profile: self.profile(),
            installation: self.installation.clone(),
            subject: self.subject.clone(),
        };
        if std::env::var_os("BELLTOWER_CONFIG_DIR").is_some() {
            // Operator-supplied profiles are exclusive to one identity, including service workers.
            let config = installation_dir();
            fs::create_dir_all(&config)?;
            self.bind(config.join(".opensci-owner").as_std_path(), false)?;
        } else {
            bt_core::select_profile(self.profile())?;
        }
        let active = ACTIVE.get_or_init(|| id);
        if !self.matches(active) {
            return Err(required());
        }
        crate::vault::update(&self.keys, &self.other_keys);
        Ok(())
    }

    pub fn matches(&self, id: &Identity) -> bool {
        self.owner() == id.owner && self.installation == id.installation
    }

    pub fn bind(&self, path: &std::path::Path, has_history: bool) -> Result<()> {
        let profile = self.profile();
        if !path.exists() && !has_history {
            let mut file = tempfile::NamedTempFile::new_in(
                path.parent().unwrap_or(std::path::Path::new(".")),
            )?;
            file.write_all(profile.as_bytes())?;
            if let Err(e) = file.persist_noclobber(path)
                && e.error.kind() != ErrorKind::AlreadyExists
            {
                return Err(e.error.into());
            }
        }
        if fs::read_to_string(path).ok().as_deref() != Some(&profile) {
            return Err(auth(
                "This data is unclaimed or belongs to a different OpenSci account. Select a new profile.",
            ));
        }
        Ok(())
    }
    pub fn owner(&self) -> String {
        format!("{}/{}", self.issuer, self.subject)
    }
}

pub struct SignIn {
    pub machine: String,
    pub code: String,
    pub url: Url,
    verifier: String,
    interval: u64,
    pub lifetime: u64,
}

impl Account {
    pub fn messages_url(&self) -> Url {
        self.origin.join("connect/messages").expect("fixed route")
    }

    pub fn open() -> Result<Self> {
        let origin = Url::parse(
            &std::env::var("BELLTOWER_ACCOUNT_ORIGIN").unwrap_or_else(|_| PRODUCTION.into()),
        )
        .map_err(|_| auth("Invalid OpenSci origin."))?;
        if origin.scheme() != "https"
            || !origin.has_host()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(auth("OpenSci requires an HTTPS origin."));
        }
        let mut http = Client::builder()
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(path) = std::env::var_os("BELLTOWER_ACCOUNT_CA_FILE") {
            let cert = reqwest::Certificate::from_pem(&fs::read(path)?)
                .map_err(|_| auth("Invalid OpenSci certificate."))?;
            http = http.add_root_certificate(cert);
        }
        let base = std::env::var_os("BELLTOWER_ACCOUNT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| installation_dir().into_std_path_buf().join("opensci"));
        let directory = base.join(format!("{:x}", Sha256::digest(origin.as_str())));
        Ok(Self {
            origin,
            directory,
            http: http
                .build()
                .map_err(|_| auth("OpenSci transport unavailable."))?,
        })
    }

    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }

    fn send(
        &self,
        action: &str,
        data: Value,
        session: Option<&Session>,
    ) -> reqwest::RequestBuilder {
        let mut request = self
            .http
            .post(
                self.origin
                    .join(&format!("connect/device/{action}"))
                    .expect("fixed route"),
            )
            .json(&data);
        if let Some(s) = session {
            request = request.bearer_auth(&s.access);
        }
        request
    }

    async fn post(&self, action: &str, data: Value, session: Option<&Session>) -> Result<Value> {
        let response = self
            .send(action, data, session)
            .send()
            .await
            .map_err(|_| BelltowerError::AccountUnavailable)?;
        match response.status() {
            StatusCode::OK => response
                .json()
                .await
                .map_err(|_| auth("Invalid OpenSci response.")),
            StatusCode::ACCEPTED => Ok(Value::Null),
            StatusCode::UNAUTHORIZED => Err(required()),
            StatusCode::FORBIDDEN => Err(auth(
                "OpenSci access denied. Check this device’s permissions.",
            )),
            StatusCode::GONE if action == "poll" => Err(BelltowerError::SignInExpired),
            StatusCode::GONE => Err(auth("OpenSci authorization expired or was cancelled.")),
            status if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
                Err(BelltowerError::AccountUnavailable)
            }
            StatusCode::TOO_MANY_REQUESTS => {
                Err(auth("Too many attempts. Try signing in again in a minute."))
            }
            StatusCode::NOT_FOUND => Err(auth(
                "This OpenSci service does not support the requested operation.",
            )),
            _ => Err(auth("OpenSci is unavailable. Please retry.")),
        }
    }

    pub async fn start(&self) -> Result<SignIn> {
        let verifier = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let machine = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
            .or_else(|| fs::read_to_string("/etc/hostname").ok())
            .map(|v| {
                v.trim()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || ".- _".contains(*c))
                    .take(80)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Belltower on {}", std::env::consts::OS));
        let reply = self
            .post(
                "start",
                json!({"challenge":challenge,"machine":machine}),
                None,
            )
            .await?;
        let code = reply["code"]
            .as_str()
            .filter(|c| {
                c.len() == 8
                    && c.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
            .ok_or_else(|| auth("Invalid device code."))?
            .to_owned();
        let url = self.origin.join("connect/device").expect("fixed route");
        Ok(SignIn {
            machine,
            code,
            url,
            verifier,
            interval: reply["interval"].as_u64().unwrap_or(2).clamp(1, 30),
            lifetime: reply["expires_in"].as_u64().unwrap_or(900).min(900),
        })
    }

    pub async fn poll(&self, login: &SignIn) -> Result<Session> {
        let until = tokio::time::Instant::now() + Duration::from_secs(login.lifetime);
        while tokio::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_secs(login.interval)).await;
            let reply = self
                .post(
                    "poll",
                    json!({"code":login.code,"verifier":login.verifier}),
                    None,
                )
                .await?;
            if !reply.is_null() {
                let session: Session =
                    serde_json::from_value(reply).map_err(|_| auth("Invalid OpenSci session."))?;
                let _guard = self.lock().await?;
                self.save(&session)?;
                return Ok(session);
            }
        }
        Err(BelltowerError::SignInExpired)
    }

    pub async fn cancel(&self, login: &SignIn) {
        let _ = self
            .post(
                "cancel",
                json!({"code":login.code,"verifier":login.verifier}),
                None,
            )
            .await;
    }

    async fn lock(&self) -> Result<fs::File> {
        fs::create_dir_all(&self.directory)?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("lock"))?;
        tokio::task::spawn_blocking(move || {
            file.lock_exclusive()?;
            Ok(file)
        })
        .await
        .map_err(|_| auth("Could not lock OpenSci session."))?
    }

    // Linux service and interactive clients share a volatile, owner-only runtime file.
    // Only a random locator is left in the configuration directory after reboot.
    fn volatile(&self) -> bool {
        cfg!(target_os = "linux")
            || (self.origin.host_str() == Some("127.0.0.1")
                && std::env::var_os("BELLTOWER_ACCOUNT_CA_FILE").is_some())
    }

    fn runtime_file(&self, name: &str) -> Result<PathBuf> {
        if name.len() != 43
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(auth("Invalid OpenSci session path."));
        }
        let dir = if cfg!(target_os = "linux") {
            PathBuf::from("/dev/shm")
        } else {
            // Disposable loopback issuers can span child processes with different temporary directories.
            self.directory.clone()
        };
        Ok(dir.join(format!("belltower-session-{name}")))
    }

    #[cfg(feature = "keychain-backend")]
    fn entry(&self) -> Result<keyring::Entry> {
        let id = format!(
            "{:x}",
            Sha256::digest(self.directory.as_os_str().as_encoded_bytes())
        );
        keyring::Entry::new("Belltower OpenSci", &id)
            .map_err(|_| auth("Cannot access secure account storage."))
    }

    fn load(&self) -> Result<Option<Session>> {
        let locator = self.directory.join("session");
        let name = match fs::read_to_string(locator) {
            Ok(v) => v,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let encoded = if self.volatile() {
            match fs::read(self.runtime_file(&name)?) {
                Ok(v) => v,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        } else {
            #[cfg(feature = "keychain-backend")]
            match self.entry()?.get_password() {
                Ok(value) => value.into_bytes(),
                Err(keyring::Error::NoEntry) => return Ok(None),
                Err(_) => return Err(auth("Unlock the system credential store to continue.")),
            }
            #[cfg(not(feature = "keychain-backend"))]
            return Err(auth("Secure account storage unavailable."));
        };
        Ok(Some(serde_json::from_slice(&encoded).map_err(|_| {
            auth("Invalid OpenSci session. Sign in again.")
        })?))
    }

    fn save(&self, session: &Session) -> Result<()> {
        let encoded = serde_json::to_string(session)?;
        let locator = self.directory.join("session");
        let mut new = tempfile::NamedTempFile::new_in(&self.directory)?;
        if self.volatile() {
            let name = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
            let file = self.runtime_file(&name)?;
            let mut contents = tempfile::NamedTempFile::new_in(file.parent().expect("runtime"))?;
            contents.write_all(encoded.as_bytes())?;
            contents.persist_noclobber(file).map_err(|e| e.error)?;
            new.write_all(name.as_bytes())?;
        } else {
            #[cfg(feature = "keychain-backend")]
            self.entry()?
                .set_password(&encoded)
                .map_err(|_| auth("Cannot save OpenSci session securely."))?;
            #[cfg(not(feature = "keychain-backend"))]
            return Err(auth("Secure account storage unavailable."));
        }
        let old = fs::read_to_string(&locator).ok();
        new.persist(locator).map_err(|e| e.error)?;
        if self.volatile()
            && let Some(name) = old
            && let Ok(file) = self.runtime_file(&name)
        {
            let _ = fs::remove_file(file);
        }
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let locator = self.directory.join("session");
        if self.volatile() {
            if let Ok(name) = fs::read_to_string(&locator)
                && let Ok(file) = self.runtime_file(&name)
            {
                let _ = fs::remove_file(file);
            }
        } else {
            #[cfg(feature = "keychain-backend")]
            match self.entry()?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => (),
                Err(_) => return Err(auth("Cannot remove the stored sign-in.")),
            }
        }
        if locator.exists() {
            fs::remove_file(locator)?;
        }
        Ok(())
    }

    pub async fn current(&self) -> Result<Option<Session>> {
        if !self.directory.join("session").exists() {
            return Ok(None);
        }
        let _guard = self.lock().await?;
        let Some(mut session) = self.load()? else {
            return Ok(None);
        };
        let refresh = session.expires <= now() + 30;
        let response = if refresh {
            self.post("refresh", json!({"refresh":session.refresh}), None)
                .await
        } else {
            self.post("status", json!({}), Some(&session)).await
        };
        let reply = match response {
            Err(BelltowerError::LoginRequired) => {
                self.clear()?;
                return Ok(None);
            }
            other => other?,
        };
        if reply["issuer"] != session.issuer
            || reply["subject"] != session.subject
            || reply["installation"] != session.installation
        {
            return Err(auth("Your OpenSci account changed. Sign in again."));
        }
        if refresh {
            let updated: Session =
                serde_json::from_value(reply).map_err(|_| auth("Invalid OpenSci session."))?;
            self.save(&updated)?;
            return Ok(Some(updated));
        }
        session.name = reply["name"].as_str().unwrap_or_default().to_owned();
        session.other_keys = serde_json::from_value(
            reply
                .get("other_keys")
                .cloned()
                .unwrap_or_else(|| json!([])),
        )
        .map_err(|_| auth("Invalid OpenSci key inventory."))?;
        session.keys = serde_json::from_value(reply["keys"].clone())
            .map_err(|_| auth("Invalid OpenSci key inventory."))?;
        Ok(Some(session))
    }

    pub async fn claim(&self, ticket: &str) -> Result<Session> {
        let reply = self.post("claim", json!({"ticket":ticket}), None).await?;
        let session: Session = serde_json::from_value(reply).map_err(|_| required())?;
        let _guard = self.lock().await?;
        self.save(&session)?;
        session.activate()?;
        Ok(session)
    }

    pub async fn require(&self) -> Result<Session> {
        let session = self.current().await?.ok_or_else(required)?;
        session.activate()?;
        Ok(session)
    }

    /// Only a controller able to block requests and dispatch while unverified
    /// may stay alive during an outage. Other supervisors must stop immediately.
    pub async fn watch(
        &self,
        session: &Session,
        suspended: Option<&tokio::sync::watch::Sender<bool>>,
    ) -> Result<()> {
        let mut expires = session.expires;
        let mut retry = 0;
        loop {
            for _ in 0..if retry == 0 { 15 } else { retry } {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if !self.directory.join("session").exists() {
                    return Err(required());
                }
                if now() >= expires {
                    return Err(BelltowerError::AccountUnavailable);
                }
            }
            // Never extend the authority of the last verified access token.
            let remaining = Duration::from_secs(expires.saturating_sub(now()));
            let check = tokio::time::timeout(remaining, self.require())
                .await
                .map_err(|_| BelltowerError::AccountUnavailable)?;
            match check {
                Ok(renewed) => {
                    // require() activates only the original owner and installation.
                    expires = renewed.expires;
                    if let Some(gate) = suspended
                        && retry != 0
                    {
                        gate.send_replace(false);
                    }
                    retry = 0;
                }
                Err(BelltowerError::AccountUnavailable) => {
                    let gate = suspended.ok_or(BelltowerError::AccountUnavailable)?;
                    gate.send_replace(true);
                    retry = (retry * 2).clamp(2, 15);
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub async fn web_cookie(&self, session: &Session) -> Result<String> {
        let reply = self
            .send("web", json!({}), Some(session))
            .send()
            .await
            .map_err(|_| auth("Cannot reach OpenSci."))?;
        if reply.status() != StatusCode::OK {
            return Err(required());
        }
        reply
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .filter(|s| s.starts_with("__Host-opensci-route="))
            .map(str::to_owned)
            .ok_or_else(required)
    }

    pub async fn logout(&self) -> Result<()> {
        let _guard = self.lock().await?;
        let existing = self.load()?;
        self.clear()?;
        if let Some(s) = existing {
            self.post("logout", json!({"refresh":s.refresh}), Some(&s))
                .await?;
        }
        Ok(())
    }

    pub async fn request(&self, session: &Session, action: &str, body: Value) -> Result<Value> {
        self.post(action, body, Some(session)).await
    }
}
