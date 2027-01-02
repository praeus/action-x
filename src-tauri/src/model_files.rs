//! Lets the user pick a model file.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use acx_core::{Error, Result};
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

/// The folder that models are kept in.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub struct ModelsFolder(pub PathBuf);

/// A file that can be added to the settings as a custom model.
#[derive(Serialize)]
pub struct PickedModel {
    /// Of the file, without its ending.
    name: String,
    file: PathBuf,
    /// In bytes.
    size: u64,
}

/// Ask the user for a GGUF file. Returns `None` if they pick none. On Android the file is
/// copied into the models folder, because apps cannot open picked files by their path.
pub async fn pick(app: AppHandle) -> Result<Option<PickedModel>> {
    let dialog = app.dialog().file();
    // Android knows no type for these files, and would let the user pick none.
    #[cfg(desktop)]
    let dialog = dialog.add_filter("GGUF", &["gguf"]).set_title("Choose a model");
    let (chosen, choice) = tokio::sync::oneshot::channel();
    dialog.pick_file(|file| {
        let _ = chosen.send(file);
    });
    let Ok(Some(file)) = choice.await else {
        return Ok(None);
    };
    let work = move || {
        #[cfg(target_os = "android")]
        let path = copy(&app, file)?;
        #[cfg(not(target_os = "android"))]
        let path = {
            let _ = &app;
            file.into_path().map_err(|e| Error::InvalidArgument(e.to_string()))?
        };
        let mut file = File::open(&path)?;
        check(&mut file)?;
        Ok(Some(PickedModel { name: stem(&path), size: file.metadata()?.len(), file: path }))
    };
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| Error::Io(std::io::Error::other(e)))?
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Fails unless a GGUF file begins here.
fn check(file: &mut impl Read) -> Result<()> {
    let mut start = [0; 4];
    match file.read_exact(&mut start) {
        Ok(()) if start == *b"GGUF" => Ok(()),
        _ => Err(Error::InvalidArgument("this is not a GGUF file".into())),
    }
}

#[cfg(target_os = "android")]
fn copy(app: &AppHandle, picked: tauri_plugin_dialog::FilePath) -> Result<PathBuf> {
    use tauri::Manager as _;
    use tauri_plugin_fs::{FsExt, OpenOptions};

    let name = app.path().file_name(&picked.to_string()).unwrap_or_default();
    let mut options = OpenOptions::new();
    options.read(true);
    let mut from = app.fs().open(picked, options)?;
    copy_into(&app.state::<ModelsFolder>().0.join("added"), &name, &mut from)
}

/// Copy a model into `folder`, under a name that is not taken yet.
#[cfg(any(target_os = "android", test))]
fn copy_into(folder: &Path, name: &str, from: &mut impl Read) -> Result<PathBuf> {
    check(from)?;
    std::fs::create_dir_all(folder)?;
    let allowed = |c: char| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' };
    let name: String = stem(Path::new(name)).chars().map(allowed).collect();
    let name = match name.trim_start_matches('.') {
        "" => "model",
        name => name,
    };
    let to = (1..)
        .map(|n| match n {
            1 => folder.join(format!("{name}.gguf")),
            n => folder.join(format!("{name}-{n}.gguf")),
        })
        .find(|path| !path.exists())
        .expect("some name is free");
    // Moved into place at the end, so that the app closing meanwhile leaves no broken model.
    let unfinished = folder.join("picked.tmp");
    let copied = File::create(&unfinished).and_then(|mut file| {
        std::io::copy(&mut (&b"GGUF"[..]).chain(from), &mut file)?;
        file.sync_all()?;
        std::fs::rename(&unfinished, &to)
    });
    if let Err(e) = copied {
        // It can be gigabytes.
        let _ = std::fs::remove_file(&unfinished);
        return Err(e.into());
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_model_is_copied_under_a_free_name() {
        let folder = std::env::temp_dir().join(format!("action-x-{}", std::process::id()));
        let copy = |name: &str, bytes: &[u8]| copy_into(&folder, name, &mut &*bytes);
        let first = copy("My model (1).gguf", b"GGUF1").unwrap();
        let second = copy("My model (1).gguf", b"GGUF2").unwrap();
        assert_eq!(first, folder.join("My-model--1-.gguf"));
        assert_eq!(second, folder.join("My-model--1--2.gguf"));
        assert_eq!(std::fs::read(second).unwrap(), b"GGUF2");
        assert!(copy("x.gguf", b"PK..").is_err() && copy("x.gguf", b"").is_err());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
