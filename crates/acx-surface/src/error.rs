use serde::Serialize;

/// Errors returned by every manager.
///
/// Serializes as `{ "kind": "...", "message": "..." }` so it can cross the
/// Tauri IPC boundary as is.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A storage backend failure, as text so this crate needs no database
    /// dependency. (`acx-surface/libsql` adds `From<libsql::Error>`.)
    #[error("database error: {0}")]
    Db(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("already exists: {0}")]
    AlreadyExists(String),

    #[error("schema not found: {0}")]
    SchemaNotFound(String),

    #[error("invalid JSON schema: {0}")]
    InvalidSchema(String),

    /// The document does not satisfy its schema. Holds one message per violation.
    #[error("schema validation failed: {}", .0.join("; "))]
    Validation(Vec<String>),

    #[error("invalid name: {0}")]
    InvalidName(String),

    #[error("invalid field path: {0}")]
    InvalidPath(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("download failed: {0}")]
    Download(String),

    /// The model is still downloading/loading, or failed to.
    #[error("model unavailable: {0}")]
    ModelUnavailable(String),

    #[error("llm error: {0}")]
    Llm(String),

    #[error("transcription error: {0}")]
    Transcription(String),

    #[error("audio error: {0}")]
    Audio(String),

    /// A plugin or the assistant ran an action that its `allowed_actions` do not
    /// include, or asked for something that is not its own.
    #[error("not allowed: {0}")]
    NotAllowed(String),

    /// The `allowed_hosts` of a plugin or of the assistant do not include a host.
    #[error("not allowed: {} may not open `{host}`", called(.caller))]
    HostNotAllowed {
        /// The name of the plugin, or [`ASSISTANT`](crate::plugins::ASSISTANT).
        caller: String,
        /// As it would be in `allowed_hosts`.
        host: String,
    },

    /// The assistant picked an action that is not read-only, and the user has not
    /// confirmed it.
    #[error("not confirmed: {0}")]
    NotConfirmed(String),

    /// A plugin misbehaved, for example by returning something that its output
    /// schema does not describe.
    #[error("plugin error: {0}")]
    Plugin(String),

    /// A plugin is running an ephemeral action, and runs one of those at a time.
    #[error("busy: {0}")]
    Busy(String),

    /// An HTTP request got no response. A response with an error status is not
    /// an error.
    #[error("http error: {0}")]
    Http(String),

    /// The store that holds secrets failed.
    #[error("secret store error: {0}")]
    Secrets(String),

    /// Something that this build or platform does not have, such as a window to
    /// show a form in.
    #[error("unavailable: {0}")]
    Unavailable(String),

    /// The service's background task is gone (shut down or panicked).
    #[error("service stopped: {0}")]
    ServiceStopped(&'static str),
}

fn called(caller: &str) -> String {
    match caller {
        crate::plugins::ASSISTANT => "the assistant".into(),
        plugin => format!("the plugin `{plugin}`"),
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(feature = "libsql")]
impl From<libsql::Error> for Error {
    fn from(e: libsql::Error) -> Self {
        Error::Db(e.to_string())
    }
}

impl Error {
    /// Stable, machine readable name of the variant.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::Db(_) => "db",
            Error::NotFound(_) => "not_found",
            Error::AlreadyExists(_) => "already_exists",
            Error::SchemaNotFound(_) => "schema_not_found",
            Error::InvalidSchema(_) => "invalid_schema",
            Error::Validation(_) => "validation",
            Error::InvalidName(_) => "invalid_name",
            Error::InvalidPath(_) => "invalid_path",
            Error::InvalidArgument(_) => "invalid_argument",
            Error::Json(_) => "json",
            Error::Io(_) => "io",
            Error::Download(_) => "download",
            Error::ModelUnavailable(_) => "model_unavailable",
            Error::Llm(_) => "llm",
            Error::Transcription(_) => "transcription",
            Error::Audio(_) => "audio",
            Error::NotAllowed(_) => "not_allowed",
            Error::HostNotAllowed { .. } => "host_not_allowed",
            Error::NotConfirmed(_) => "not_confirmed",
            Error::Plugin(_) => "plugin",
            Error::Busy(_) => "busy",
            Error::Http(_) => "http",
            Error::Secrets(_) => "secrets",
            Error::Unavailable(_) => "unavailable",
            Error::ServiceStopped(_) => "service_stopped",
        }
    }
}

impl Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("Error", 3)?;
        s.serialize_field("kind", self.kind())?;
        s.serialize_field("message", &self.to_string())?;
        match self {
            Error::Validation(errors) => s.serialize_field("details", errors)?,
            Error::HostNotAllowed { caller, host } => {
                let details = serde_json::json!({ "caller": caller, "host": host });
                s.serialize_field("details", &details)?
            }
            _ => s.serialize_field("details", &Option::<()>::None)?,
        }
        s.end()
    }
}
