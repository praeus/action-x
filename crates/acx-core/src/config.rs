//! Config files that are changed outside the app: `config.json` in the app data
//! folder, and `plugins.json` in the plugins folder.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::plugins::{AssistantSettings, PLUGINS_FILE};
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

    /// Like [`Folders::load`], after writing the files that are missing:
    /// `config.json` with the defaults, and a `plugins.json` that lists the
    /// `standard` plugins, which are compiled into the app, and what the assistant may
    /// use.
    ///
    /// This makes those plugins opt-out: removing one from the file turns it off.
    /// Files that exist are left alone, so it stays off, and one that a later
    /// version adds to `standard` has to be listed by hand.
    pub fn init(app_dir: impl Into<PathBuf>, standard: &[&str]) -> Result<Self> {
        let app_dir = app_dir.into();
        write_if_missing(
            &app_dir.join(CONFIG_FILE),
            &json!({"data_dir": ".", "models_dir": "models", "plugins_dir": "plugins"}),
        )?;
        let folders = Self::load(app_dir)?;
        let plugins: Vec<_> = standard
            .iter()
            .map(|name| json!({ "internal": name }))
            .collect();
        write_if_missing(
            &folders.plugins.join(PLUGINS_FILE),
            &json!({ "plugins": plugins, "assistant": AssistantSettings::default() }),
        )?;
        Ok(folders)
    }
}

/// Write a JSON file and its folder, unless there is such a file.
fn write_if_missing(path: &Path, contents: &Value) -> Result<()> {
    if path.try_exists()? {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    replace_file(path, &serde_json::to_vec_pretty(contents)?)?;
    Ok(())
}

/// Write a whole file or leave it as it was.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let new = path.with_extension("json.new");
    let mut file = File::create(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(new, path)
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
    fn the_first_start_writes_the_files_and_later_ones_leave_them() {
        let dir = tempfile::tempdir().unwrap();
        let app_dir = dir.path().join("new");
        let folders = Folders::init(&app_dir, &["http", "env"]).unwrap();
        assert_eq!(folders, Folders::new(&app_dir));
        let list = app_dir.join("plugins").join(PLUGINS_FILE);
        let listed: Value = read_json(&list).unwrap();
        let expected = json!([{"internal": "http"}, {"internal": "env"}]);
        assert_eq!(listed["plugins"], expected);
        assert_eq!(listed["assistant"], json!(AssistantSettings::default()));

        // Someone turns a plugin off, and the app gains another.
        let edited = r#"{"plugins": [{"internal": "env"}]}"#;
        fs::write(&list, edited).unwrap();
        fs::write(app_dir.join(CONFIG_FILE), r#"{"data_dir": "data"}"#).unwrap();
        let folders = Folders::init(&app_dir, &["http", "env", "forms"]).unwrap();
        assert_eq!(folders.data, app_dir.join("data"));
        assert_eq!(fs::read_to_string(&list).unwrap(), edited);
    }

    #[test]
    fn the_list_is_written_to_the_plugins_folder_that_is_set() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(CONFIG_FILE), r#"{"plugins_dir": "addons"}"#).unwrap();
        Folders::init(dir.path(), &[]).unwrap();
        assert!(dir.path().join("addons").join(PLUGINS_FILE).exists());
        assert!(!dir.path().join("plugins").exists());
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
