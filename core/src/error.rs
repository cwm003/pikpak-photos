#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("not configured: {msg}")]
    NotConfigured { msg: String },
    #[error("authentication failed")]
    Auth,
    #[error("not found: {path}")]
    NotFound { path: String },
    #[error("network error: {msg}")]
    Network { msg: String },
    #[error("server returned HTTP {status} for {method} {path}")]
    Http { status: u16, method: String, path: String },
    /// 429 or 503: the server wants us to slow down. Not the file's fault.
    #[error("server is rate limiting (HTTP {status}) for {method} {path}")]
    RateLimited { status: u16, method: String, path: String, retry_after_secs: Option<u64> },
    #[error("database error: {msg}")]
    Db { msg: String },
    #[error("io error: {msg}")]
    Io { msg: String },
    #[error("invalid input: {msg}")]
    Invalid { msg: String },
}

pub type Result<T> = std::result::Result<T, CoreError>;

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        CoreError::Db { msg: e.to_string() }
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        CoreError::Io { msg: e.to_string() }
    }
}

impl From<reqwest::Error> for CoreError {
    fn from(e: reqwest::Error) -> Self {
        CoreError::Network { msg: e.to_string() }
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        CoreError::Invalid { msg: e.to_string() }
    }
}
