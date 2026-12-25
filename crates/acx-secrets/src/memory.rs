use std::collections::BTreeMap;
use std::sync::Mutex;

use acx_surface::name::{validate_name, validate_namespace};
use acx_surface::Result;
use async_trait::async_trait;

use crate::SecretStore;

/// [`SecretStore`] that forgets everything when dropped, for tests.
#[derive(Default)]
pub struct MemoryStore(Mutex<BTreeMap<(String, String), String>>);

fn key(namespace: &str, name: &str) -> Result<(String, String)> {
    validate_namespace(namespace)?;
    validate_name(name)?;
    Ok((namespace.to_owned(), name.to_owned()))
}

#[async_trait]
impl SecretStore for MemoryStore {
    async fn get(&self, namespace: &str, name: &str) -> Result<Option<String>> {
        let key = key(namespace, name)?;
        Ok(self.0.lock().unwrap().get(&key).cloned())
    }

    async fn set(&self, namespace: &str, name: &str, value: &str) -> Result<()> {
        let key = key(namespace, name)?;
        self.0.lock().unwrap().insert(key, value.to_owned());
        Ok(())
    }

    async fn delete(&self, namespace: &str, name: &str) -> Result<bool> {
        let key = key(namespace, name)?;
        Ok(self.0.lock().unwrap().remove(&key).is_some())
    }
}
