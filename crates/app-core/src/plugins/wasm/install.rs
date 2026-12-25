//! Copying a plugin into the plugins folder and listing it in `plugins.json`.

use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use zip::ZipArchive;

use super::folder::PLUGIN_FILE;
use crate::plugins::startup::{PluginsFile, PLUGINS_FILE};
use crate::plugins::PluginSettings;
use crate::{Error, Result};

/// The most a plugin may take up on disk.
const MAX_BYTES: u64 = 200 << 20;
const MAX_FILES: usize = 10_000;

/// A copy of a plugin that is not installed yet, in a temporary folder inside the
/// plugins folder. Deleted when dropped.
pub struct Staging {
    plugins_dir: PathBuf,
    dir: PathBuf,
    /// The plugin's folder: `dir`, or the one folder in it.
    folder: PathBuf,
}

impl Staging {
    /// Copy a plugin's folder, or unpack a zip file of one.
    pub fn copy(source: &Path, plugins_dir: &Path) -> Result<Self> {
        let kind = fs::metadata(source)
            .map_err(|e| Error::NotFound(format!("plugin {}: {e}", source.display())))?;
        fs::create_dir_all(plugins_dir)?;
        if kind.is_dir()
            && plugins_dir
                .canonicalize()?
                .starts_with(source.canonicalize()?)
        {
            return Err(Error::InvalidArgument(format!(
                "{} contains the plugins folder",
                source.display()
            )));
        }
        let dir = plugins_dir.join(format!(".install-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let mut staging = Self {
            plugins_dir: plugins_dir.to_owned(),
            folder: dir.clone(),
            dir,
        };
        let mut budget = Budget::default();
        if kind.is_dir() {
            copy_folder(source, &staging.dir, &mut budget)?;
        } else {
            unzip(source, &staging.dir, &mut budget)?;
        }
        // Zipping a folder often puts the folder itself in the archive.
        if !staging.dir.join(PLUGIN_FILE).exists() {
            let entries = fs::read_dir(&staging.dir)?.collect::<std::io::Result<Vec<_>>>()?;
            if let [only] = entries.as_slice() {
                if only.path().join(PLUGIN_FILE).exists() {
                    staging.folder = only.path();
                }
            }
        }
        Ok(staging)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Move the plugin to its place and list it.
    pub fn install(self, name: &str, settings: &PluginSettings) -> Result<Installed> {
        let place = self.plugins_dir.join(name);
        if fs::symlink_metadata(&place).is_ok() {
            return Err(Error::AlreadyExists(format!(
                "plugin folder {}",
                place.display()
            )));
        }
        let list = self.plugins_dir.join(PLUGINS_FILE);
        let mut file = PluginsFile::read(&self.plugins_dir)?;
        let mut entry = Map::from_iter([("path".to_owned(), Value::from(name))]);
        if let Value::Object(settings) = serde_json::to_value(settings)? {
            entry.extend(settings);
        }
        file.plugins.push(entry.into());
        let previous = match fs::read(&list) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };

        fs::rename(&self.folder, &place)?;
        let installed = Installed {
            place,
            list,
            previous,
            kept: false,
        };
        replace_file(&installed.list, &serde_json::to_vec_pretty(&file)?)?;
        Ok(installed)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Already gone if it was moved into place.
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A plugin that is in its place and listed. Undone when dropped, unless kept.
pub struct Installed {
    place: PathBuf,
    list: PathBuf,
    previous: Option<Vec<u8>>,
    kept: bool,
}

impl Installed {
    pub fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        let list = match &self.previous {
            Some(bytes) => replace_file(&self.list, bytes),
            None => fs::remove_file(&self.list).or_else(|e| match e.kind() {
                ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            }),
        };
        for result in [list, fs::remove_dir_all(&self.place)] {
            if let Err(e) = result {
                tracing::error!("cannot undo installing {}: {e}", self.place.display());
            }
        }
    }
}

/// Write a whole file or leave it as it was.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let new = path.with_extension("json.new");
    let mut file = File::create(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(new, path)
}

/// How much has been copied.
#[derive(Default)]
struct Budget {
    bytes: u64,
    files: usize,
}

impl Budget {
    fn copy(&mut self, from: impl Read, to: &Path) -> Result<()> {
        self.count_entry()?;
        let left = MAX_BYTES - self.bytes;
        let mut file = File::create_new(to)?;
        let copied = std::io::copy(&mut from.take(left + 1), &mut file)?;
        if copied > left {
            return Err(Error::InvalidArgument(format!(
                "the plugin is larger than {} MB",
                MAX_BYTES >> 20
            )));
        }
        self.bytes += copied;
        Ok(())
    }

    fn count_entry(&mut self) -> Result<()> {
        self.files += 1;
        if self.files > MAX_FILES {
            return Err(Error::InvalidArgument(format!(
                "the plugin has more than {MAX_FILES} files"
            )));
        }
        Ok(())
    }
}

fn copy_folder(from: &Path, to: &Path, budget: &mut Budget) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        // Does not follow links.
        let kind = entry.file_type()?;
        let to = to.join(entry.file_name());
        if kind.is_dir() {
            budget.count_entry()?;
            fs::create_dir(&to)?;
            copy_folder(&entry.path(), &to, budget)?;
        } else if kind.is_file() {
            budget.copy(File::open(entry.path())?, &to)?;
        } else {
            return Err(refused(&entry.path().display().to_string()));
        }
    }
    Ok(())
}

fn unzip(from: &Path, to: &Path, budget: &mut Budget) -> Result<()> {
    let bad = |e: zip::result::ZipError| {
        Error::InvalidArgument(format!("{} cannot be unzipped: {e}", from.display()))
    };
    let mut archive = ZipArchive::new(File::open(from)?).map_err(bad)?;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(bad)?;
        // `None` for a path that leads out of the folder.
        let path = match entry.enclosed_name() {
            Some(path) if !entry.is_symlink() => to.join(path),
            _ => return Err(refused(&entry.name().map_err(bad)?)),
        };
        if entry.is_dir() {
            budget.count_entry()?;
            fs::create_dir_all(&path)?;
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            budget.copy(entry, &path)?;
        }
    }
    Ok(())
}

fn refused(path: &str) -> Error {
    Error::InvalidArgument(format!(
        "the plugin contains `{path}`, which is a link or leads out of its folder"
    ))
}
