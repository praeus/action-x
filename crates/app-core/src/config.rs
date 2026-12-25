//! Config files that are written outside the app: `config.json` in the app data
//! folder, and `plugins.json` in the plugins folder.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::{Error, Result};

/// The name of the config file in the app data folder.
pub const CONFIG_FILE: &str = "config.json";

/// Where the app keeps its files, as set by `config.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folders {
    /// Databases and logs.
    pub data: PathBuf,
    /// The models of the LLM and transcription. Missing ones are downloaded here.
    pub models: PathBuf,
    /// Installed plugins, and `plugins.json`.
    pub plugins: PathBuf,
}

/// The contents of `config.json`.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    #[serde(default)]
    data_dir: Option<PathBuf>,
    #[serde(default)]
    models_dir: Option<PathBuf>,
    #[serde(default)]
    plugins_dir: Option<PathBuf>,
}

impl Folders {
    /// The defaults: `app_dir` itself for data, and `models` and `plugins` in it.
    pub fn new(app_dir: impl Into<PathBuf>) -> Self {
        let data = app_dir.into();
        Self {
            models: data.join("models"),
            plugins: data.join("plugins"),
            data,
        }
    }

    /// Read `config.json` in `app_dir`. Relative paths in it start from
    /// `app_dir`. Whatever it leaves out has the default, as does everything if
    /// there is no such file. The default for models is `models` in the data
    /// folder, wherever that is.
    pub fn load(app_dir: impl Into<PathBuf>) -> Result<Self> {
        let app_dir = app_dir.into();
        let file: ConfigFile = read_json_if_exists(&app_dir.join(CONFIG_FILE))?.unwrap_or_default();
        let resolve = |dir: Option<PathBuf>| dir.map(|dir| app_dir.join(dir));
        let data = resolve(file.data_dir).unwrap_or_else(|| app_dir.clone());
        Ok(Self {
            models: resolve(file.models_dir).unwrap_or_else(|| data.join("models")),
            plugins: resolve(file.plugins_dir).unwrap_or_else(|| app_dir.join("plugins")),
            data,
        })
    }
}

/// Read a JSON file. Errors name it.
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    read_json_if_exists(path)?.ok_or_else(|| Error::NotFound(format!("file {}", path.display())))
}

pub(crate) fn read_json_if_exists<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            let message = format!("{}: {e}", path.display());
            return Err(std::io::Error::new(e.kind(), message).into());
        }
    };
    // Some Windows editors start files with a byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text)
        .map(Some)
        .map_err(|e| Error::InvalidArgument(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_default_to_the_app_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::load(dir.path()).unwrap();
        assert_eq!(folders, Folders::new(dir.path()));
        assert_eq!(folders.data, dir.path());
        assert_eq!(folders.models, dir.path().join("models"));
        assert_eq!(folders.plugins, dir.path().join("plugins"));
    }

    #[test]
    fn folders_can_be_relative_or_absolute() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let config = serde_json::json!({"data_dir": "data", "plugins_dir": elsewhere.path()});
        let text = format!("\u{feff}{config}");
        std::fs::write(dir.path().join(CONFIG_FILE), text).unwrap();
        let folders = Folders::load(dir.path()).unwrap();
        assert_eq!(folders.data, dir.path().join("data"));
        assert_eq!(folders.plugins, elsewhere.path());
        // Follows the data folder unless it is set too.
        assert_eq!(folders.models, dir.path().join("data/models"));

        let config = serde_json::json!({"data_dir": "data", "models_dir": "big/models"});
        std::fs::write(dir.path().join(CONFIG_FILE), config.to_string()).unwrap();
        let folders = Folders::load(dir.path()).unwrap();
        assert_eq!(folders.data, dir.path().join("data"));
        assert_eq!(folders.models, dir.path().join("big/models"));
    }

    #[test]
    fn a_bad_config_file_is_an_error_that_names_it() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["{", r#"{"data_dri": "x"}"#, r#"{"data_dir": 1}"#] {
            std::fs::write(dir.path().join(CONFIG_FILE), bad).unwrap();
            let error = Folders::load(dir.path()).unwrap_err().to_string();
            assert!(error.contains(CONFIG_FILE), "{error}");
        }
    }
}
