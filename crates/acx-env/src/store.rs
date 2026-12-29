use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use acx_surface::name::{validate_name, validate_namespace};
use acx_surface::{Error, Result, GLOBAL_NAMESPACE};

/// Variables by name.
pub type Variables = BTreeMap<String, String>;

/// By plugin.
type AllVariables = BTreeMap<String, Variables>;

/// The variables of every plugin: those set until the app closes, which are in
/// memory, and those that persist, which are in a file. Where both have a name,
/// the one in memory counts.
///
/// The file is JSON, `{"<plugin>": {"<name>": "<value>"}}`. It is read each time, so
/// it can be edited while the app runs.
///
/// Under the name `global`, which no plugin can have, are the variables that every
/// plugin and the assistant can read.
///
/// The plugin is trusted: this does not check who is calling.
pub struct EnvStore(Arc<Inner>);

struct Inner {
    path: PathBuf,
    /// Held while the file is in use, too.
    memory: Mutex<AllVariables>,
}

impl EnvStore {
    /// The file and its folder are created when first needed.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(Arc::new(Inner {
            path: path.into(),
            memory: Mutex::default(),
        }))
    }

    pub async fn list(&self, plugin: &str) -> Result<Variables> {
        self.with(plugin, |inner, memory, plugin| {
            let mut variables = inner.read()?.remove(plugin).unwrap_or_default();
            variables.extend(memory.get(plugin).cloned().unwrap_or_default());
            Ok(variables)
        })
        .await
    }

    pub async fn get(&self, plugin: &str, name: &str) -> Result<Option<String>> {
        validate_name(name)?;
        Ok(self.list(plugin).await?.remove(name))
    }

    /// Set a variable until the app closes, or for good if `persist`. A persistent
    /// value that is only overridden comes back when the app restarts.
    pub async fn set(&self, plugin: &str, name: &str, value: &str, persist: bool) -> Result<()> {
        validate_name(name)?;
        let (name, value) = (name.to_owned(), value.to_owned());
        self.with(plugin, move |inner, memory, plugin| {
            if persist {
                let mut file = inner.read()?;
                let variables = file.entry(plugin.to_owned()).or_default();
                variables.insert(name.clone(), value);
                inner.write(&file)?;
                remove(memory, plugin, &name);
            } else {
                let variables = memory.entry(plugin.to_owned()).or_default();
                variables.insert(name, value);
            }
            Ok(())
        })
        .await
    }

    /// Remove a variable for good. Returns whether it was set.
    pub async fn delete(&self, plugin: &str, name: &str) -> Result<bool> {
        validate_name(name)?;
        let name = name.to_owned();
        self.with(plugin, move |inner, memory, plugin| {
            let mut file = inner.read()?;
            let persisted = remove(&mut file, plugin, &name);
            if persisted {
                inner.write(&file)?;
            }
            Ok(remove(memory, plugin, &name) || persisted)
        })
        .await
    }

    /// Run `work` on a thread that may block. It finishes even if this future is
    /// dropped.
    async fn with<T: Send + 'static>(
        &self,
        plugin: &str,
        work: impl FnOnce(&Inner, &mut AllVariables, &str) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if plugin != GLOBAL_NAMESPACE {
            validate_namespace(plugin)?;
        }
        let (inner, plugin) = (self.0.clone(), plugin.to_owned());
        tokio::task::spawn_blocking(move || {
            work(&inner, &mut inner.memory.lock().unwrap(), &plugin)
        })
        .await
        .map_err(|e| Error::Plugin(e.to_string()))?
    }
}

fn remove(all: &mut AllVariables, plugin: &str, name: &str) -> bool {
    let Some(variables) = all.get_mut(plugin) else {
        return false;
    };
    let removed = variables.remove(name).is_some();
    if variables.is_empty() {
        all.remove(plugin);
    }
    removed
}

impl Inner {
    fn read(&self) -> Result<AllVariables> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(AllVariables::new()),
            Err(e) => return Err(e.into()),
        };
        // Some Windows editors start files with a byte order mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        serde_json::from_str(text)
            .map_err(|e| Error::InvalidArgument(format!("{}: {e}", self.path.display())))
    }

    /// Write the whole file or leave it as it was.
    fn write(&self, all: &AllVariables) -> Result<()> {
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let new = self.path.with_extension("json.new");
        let mut file = File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(all)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(new, &self.path)?;
        Ok(())
    }
}
