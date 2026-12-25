use std::sync::Arc;

use acx_surface::name::{validate_name, validate_namespace};
use acx_surface::{Error, Result};
use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::SecretStore;

#[cfg(target_os = "android")]
use keyring_core as keyring;

/// [`SecretStore`] in the credential store of the OS: Credential Manager on
/// Windows, Keychain on macOS, the Secret Service on Linux, and preferences
/// encrypted with a Keystore key on Android.
///
/// It keeps plugins apart. On a desktop, other programs of the same user may be
/// able to read the store too.
pub struct KeyringStore {
    app: String,
    /// Held during each operation, since stores do not promise to keep the order
    /// of operations from different threads.
    lock: Arc<Mutex<()>>,
}

impl KeyringStore {
    /// `app` sets this app's secrets apart from those of others: use its
    /// identifier, such as `com.example.app`.
    pub fn new(app: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            lock: Arc::default(),
        }
    }

    /// Run `operation` on the entry of a secret, on a thread that may block.
    async fn with_entry<T: Send + 'static>(
        &self,
        namespace: &str,
        name: &str,
        operation: impl FnOnce(keyring::Entry) -> keyring::Result<T> + Send + 'static,
    ) -> Result<Option<T>> {
        let (service, user) = entry_key(&self.app, namespace, name)?;
        // Moved to the thread, which goes on if this future is dropped.
        let guard = self.lock.clone().lock_owned().await;
        let result = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            operation(open(&service, &user)?)
        })
        .await
        .map_err(|_| Error::Secrets("the credential store panicked".into()))?;
        match result {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(convert(e)),
        }
    }
}

/// The service and user that a secret is stored under.
///
/// Windows joins the two as `user.service` and ignores case. Neither may let two
/// secrets meet: namespaces and names have no dots or slashes, and capitals are
/// escaped.
fn entry_key(app: &str, namespace: &str, name: &str) -> Result<(String, String)> {
    validate_namespace(namespace)?;
    validate_name(name)?;
    let service = format!("{app}/{}", escape_capitals(namespace));
    Ok((service, escape_capitals(name)))
}

/// Write `Ab` as `^ab`. Names cannot contain `^`.
fn escape_capitals(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            escaped.push('^');
        }
        escaped.push(c.to_ascii_lowercase());
    }
    escaped
}

#[cfg(not(target_os = "android"))]
fn open(service: &str, user: &str) -> keyring::Result<keyring::Entry> {
    // `Entry::new` would only say that there is no store.
    if let Err(e) = keyring::Entry::store_status() {
        return Err(keyring::Error::NoStorageAccess(e.to_string().into()));
    }
    keyring::Entry::new(service, user)
}

#[cfg(target_os = "android")]
fn open(service: &str, user: &str) -> keyring::Result<keyring::Entry> {
    // Callers hold the lock, so only one of them sets the store.
    if keyring::get_default_store().is_none() {
        keyring::set_default_store(android_native_keyring_store::Store::new()?);
    }
    keyring::Entry::new(service, user)
}

/// Leaves out the contents of the store, which some errors carry.
fn convert(error: keyring::Error) -> Error {
    match error {
        keyring::Error::TooLong(what, limit) => Error::InvalidArgument(format!(
            "the {what} is longer than the {limit} that the credential store holds"
        )),
        keyring::Error::BadEncoding(_) | keyring::Error::BadDataFormat(..) => {
            Error::Secrets("the stored value is malformed".into())
        }
        keyring::Error::Ambiguous(_) => Error::Secrets("more than one stored value matches".into()),
        other => Error::Secrets(other.to_string()),
    }
}

#[async_trait]
impl SecretStore for KeyringStore {
    async fn get(&self, namespace: &str, name: &str) -> Result<Option<String>> {
        self.with_entry(namespace, name, |entry| {
            let bytes = entry.get_secret()?;
            String::from_utf8(bytes).map_err(|e| keyring::Error::BadEncoding(e.into_bytes()))
        })
        .await
    }

    async fn set(&self, namespace: &str, name: &str, value: &str) -> Result<()> {
        // As bytes, since Windows would store a password as UTF-16 and so hold
        // half as much.
        let value = value.as_bytes().to_vec();
        let done = self
            .with_entry(namespace, name, move |entry| entry.set_secret(&value))
            .await?;
        done.ok_or_else(|| Error::Secrets("the credential store did not keep the value".into()))
    }

    async fn delete(&self, namespace: &str, name: &str) -> Result<bool> {
        let deleted = self
            .with_entry(namespace, name, |entry| entry.delete_credential())
            .await?;
        Ok(deleted.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How Windows would name a secret, given that it ignores case.
    fn on_windows(namespace: &str, name: &str) -> String {
        let (service, user) = entry_key("com.example.app", namespace, name).unwrap();
        format!("{user}.{service}").to_lowercase()
    }

    #[test]
    fn no_two_secrets_share_an_entry() {
        let names = [
            "a", "A", "b", "ab", "aB", "Ab", "AB", "a-b", "a_b", "-", "_",
        ];
        let mut seen = std::collections::BTreeSet::new();
        for namespace in names {
            for name in names {
                assert!(
                    seen.insert(on_windows(namespace, name)),
                    "{namespace} {name}"
                );
            }
        }
    }

    #[test]
    fn names_that_could_reach_another_entry_are_refused() {
        for bad in ["", "a/b", "a.b", "^a", "../a", "a\0"] {
            assert!(entry_key("app", bad, "name").is_err(), "{bad:?}");
            assert!(entry_key("app", "gmail", bad).is_err(), "{bad:?}");
        }
        assert!(entry_key("app", "global", "name").is_err());
    }

    #[test]
    fn errors_do_not_show_stored_values() {
        let secret = b"hunter2\xff".to_vec();
        for error in [
            keyring::Error::BadEncoding(secret.clone()),
            keyring::Error::BadDataFormat(secret, "hunter2".into()),
        ] {
            let shown = format!("{:?}", convert(error));
            assert!(
                !shown.contains("hunter2") && !shown.contains("104"),
                "{shown}"
            );
        }
    }
}
