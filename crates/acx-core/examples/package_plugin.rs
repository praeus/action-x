//! Builds a WASM plugin written in Rust and packages it as a folder and a zip
//! file, ready to install:
//!
//! ```text
//! rustup target add wasm32-wasip2
//! cargo run -p acx-core --no-default-features --features wasm --example package_plugin -- plugins/hello
//! ```
//!
//! writes `plugins/hello/dist/hello/` and `plugins/hello/dist/hello.zip`.

use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn main() -> Result<(), Box<dyn Error>> {
    let source: PathBuf = std::env::args_os()
        .nth(1)
        .ok_or("give the plugin's folder")?
        .into();
    let status = Command::new("cargo")
        .args(["build", "--release", "--target", "wasm32-wasip2"])
        .arg("--manifest-path")
        .arg(source.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(source.join("target"))
        .status()?;
    if !status.success() {
        return Err("the plugin does not build".into());
    }

    let plugin: serde_json::Value = serde_json::from_slice(&fs::read(source.join("plugin.json"))?)?;
    let name = plugin["name"].as_str().ok_or("plugin.json has no name")?;
    let mut files: Vec<PathBuf> = ["plugin.json", "metadata.json", "actions.json"]
        .map(|file| source.join(file))
        .into();
    for entry in fs::read_dir(source.join("target/wasm32-wasip2/release"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "wasm") {
            files.push(path);
        }
    }

    let dist = source.join("dist");
    let folder = dist.join(name);
    fs::create_dir_all(&folder)?;
    let zip_path = dist.join(format!("{name}.zip"));
    let mut zip = ZipWriter::new(File::create(&zip_path)?);
    for path in &files {
        let file = path.file_name().unwrap().to_str().unwrap();
        let bytes = fs::read(path)?;
        fs::write(folder.join(file), &bytes)?;
        zip.start_file(file, SimpleFileOptions::default())?;
        zip.write_all(&bytes)?;
    }
    zip.finish()?;
    println!("{}\n{}", folder.display(), zip_path.display());
    Ok(())
}
