use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    Config,
    Auth,
    Provider,
    Tool,
    Protocol,
    Storage,
    NotFound,
    #[default]
    Runtime,
    Unsupported,
}

impl ErrorClass {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Auth => "auth",
            Self::Provider => "provider",
            Self::Tool => "tool",
            Self::Protocol => "protocol",
            Self::Storage => "storage",
            Self::NotFound => "not_found",
            Self::Runtime => "runtime",
            Self::Unsupported => "unsupported",
        }
    }
}

impl std::fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The provider's reason for refusing a request determines recovery and scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderLimit {
    Busy,
    CreditWait,
    Billing,
    Authentication,
}

impl ProviderLimit {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Busy => "provider_busy",
            Self::CreditWait => "provider_credit_wait",
            Self::Billing => "provider_billing",
            Self::Authentication => "provider_authentication",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [
            Self::Busy,
            Self::CreditWait,
            Self::Billing,
            Self::Authentication,
        ]
        .into_iter()
        .find(|limit| limit.code() == code)
    }

    pub fn error(self, message: impl Into<String>) -> BelltowerError {
        BelltowerError::ProviderLimit(self, message.into())
    }

    /// Other models on this connection use the same credentials and credit.
    pub const fn connection_wide(self) -> bool {
        !matches!(self, Self::Busy)
    }
}

#[derive(Debug, Error)]
pub enum BelltowerError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("authentication error: {0}")]
    Auth(String),
    #[error("login_required. Run belltower login to sign in with ORCID.")]
    LoginRequired,
    #[error("OpenSci is temporarily unavailable. Check your connection and retry.")]
    AccountUnavailable,
    #[error("Sign-in expired or was cancelled. Run belltower login for a new code.")]
    SignInExpired,
    #[error("provider timed out {0}")]
    ProviderTimeout(&'static str),
    #[error("{1}")]
    ProviderLimit(ProviderLimit, String),
    #[error("model discovery failed with HTTP {0}")]
    ProviderCatalogHttp(u16),
    #[error("could not reach the model catalog")]
    ProviderCatalogUnreachable,
    #[error("provider error: {0}")]
    Provider(String),
    #[error("tool error: {0}")]
    Tool(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("Chat settings changed. Review the model and provider before trying again.")]
    SettingsChanged,
    #[error("storage error: {0}")]
    Storage(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("invalid state: {0}")]
    InvalidState(String),
    #[error("invalid state: another Belltower controller is using journal {0}")]
    JournalInUse(std::path::PathBuf),
    #[error("unsupported operation: {0}")]
    Unsupported(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("toml deserialize error: {0}")]
    TomlDeserialize(#[from] toml::de::Error),
    #[error("toml serialize error: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("url parse error: {0}")]
    Url(#[from] url::ParseError),
}

impl BelltowerError {
    #[must_use]
    pub const fn class(&self) -> ErrorClass {
        match self {
            Self::Config(_) | Self::TomlDeserialize(_) | Self::TomlSerialize(_) => {
                ErrorClass::Config
            }
            Self::Auth(_)
            | Self::LoginRequired
            | Self::AccountUnavailable
            | Self::SignInExpired => ErrorClass::Auth,
            Self::ProviderTimeout(_)
            | Self::ProviderLimit(..)
            | Self::ProviderCatalogHttp(_)
            | Self::ProviderCatalogUnreachable
            | Self::Provider(_) => ErrorClass::Provider,
            Self::Tool(_) => ErrorClass::Tool,
            Self::Protocol(_) | Self::SettingsChanged | Self::Json(_) => ErrorClass::Protocol,
            Self::Storage(_) => ErrorClass::Storage,
            Self::NotFound(_) => ErrorClass::NotFound,
            Self::Runtime(_)
            | Self::InvalidState(_)
            | Self::JournalInUse(_)
            | Self::Io(_)
            | Self::Url(_) => ErrorClass::Runtime,
            Self::Unsupported(_) => ErrorClass::Unsupported,
        }
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "config_error",
            Self::Auth(_) => "auth_error",
            Self::LoginRequired => "login_required",
            Self::AccountUnavailable => "account_unavailable",
            Self::SignInExpired => "sign_in_expired",
            Self::Provider(_) | Self::ProviderCatalogHttp(_) | Self::ProviderCatalogUnreachable => {
                "provider_error"
            }
            Self::ProviderLimit(limit, _) => limit.code(),
            Self::ProviderTimeout(_) => "provider_timeout",
            Self::Tool(_) => "tool_error",
            Self::Protocol(_) => "protocol_error",
            Self::SettingsChanged => "settings_changed",
            Self::Storage(_) => "storage_error",
            Self::NotFound(_) => "not_found",
            Self::Runtime(_) => "runtime_error",
            Self::InvalidState(_) | Self::JournalInUse(_) => "invalid_state",
            Self::Unsupported(_) => "unsupported_operation",
            Self::Io(_) => "io_error",
            Self::Json(_) => "json_error",
            Self::TomlDeserialize(_) => "toml_deserialize_error",
            Self::TomlSerialize(_) => "toml_serialize_error",
            Self::Url(_) => "url_parse_error",
        }
    }

    #[must_use]
    pub const fn retryable(&self) -> bool {
        match self {
            Self::AccountUnavailable
            | Self::Provider(_)
            | Self::ProviderTimeout(_)
            | Self::ProviderLimit(ProviderLimit::Busy | ProviderLimit::CreditWait, _)
            | Self::Protocol(_)
            | Self::Storage(_)
            | Self::Runtime(_) => true,
            Self::ProviderCatalogHttp(status) => *status >= 500 || *status == 429,
            Self::ProviderCatalogUnreachable => true,
            Self::NotFound(_)
            | Self::SettingsChanged
            | Self::ProviderLimit(ProviderLimit::Billing | ProviderLimit::Authentication, _) => {
                false
            }
            Self::Io(_) | Self::InvalidState(_) | Self::JournalInUse(_) => true,
            Self::Config(_)
            | Self::Auth(_)
            | Self::LoginRequired
            | Self::SignInExpired
            | Self::Tool(_)
            | Self::Unsupported(_)
            | Self::Json(_)
            | Self::TomlDeserialize(_)
            | Self::TomlSerialize(_)
            | Self::Url(_) => false,
        }
    }
}

pub type Result<T> = std::result::Result<T, BelltowerError>;
