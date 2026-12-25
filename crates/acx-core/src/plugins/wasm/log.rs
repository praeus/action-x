//! The log file of a plugin.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use time::macros::format_description;
use time::OffsetDateTime;

/// When a log reaches this size it is set aside, replacing the one before it.
const MAX_FILE_BYTES: u64 = 5 << 20;
/// Longer messages are cut.
const MAX_MESSAGE_BYTES: usize = 64 << 10;

/// Appends to `<name>.log`. The file is created by the first message. Problems
/// with it do not reach the plugin.
pub struct PluginLog {
    path: PathBuf,
    file: Mutex<Option<(File, u64)>>,
}

impl PluginLog {
    pub fn new(folder: PathBuf, plugin: &str) -> Self {
        Self {
            path: folder.join(format!("{plugin}.log")),
            file: Mutex::default(),
        }
    }

    pub fn write(&self, level: &str, action: &str, message: &str) {
        let mut cut = message.len().min(MAX_MESSAGE_BYTES);
        while !message.is_char_boundary(cut) {
            cut -= 1;
        }
        // Indented, so that a line of a message cannot pass for another entry.
        let message = message[..cut].trim_end().replace('\n', "\n    ");
        let format = format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        );
        let time = OffsetDateTime::now_utc().format(format).unwrap_or_default();
        let line = format!("{time} {level:<5} {action}: {message}\n");
        if let Err(e) = self.append(line.as_bytes()) {
            tracing::warn!("cannot write to {}: {e}", self.path.display());
        }
    }

    fn append(&self, line: &[u8]) -> std::io::Result<()> {
        let mut slot = self.file.lock().unwrap();
        let (mut file, size) = match slot.take() {
            Some(open) => open,
            None => {
                if let Some(folder) = self.path.parent() {
                    std::fs::create_dir_all(folder)?;
                }
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?;
                let size = file.metadata()?.len();
                (file, size)
            }
        };
        file.write_all(line)?;
        let size = size + line.len() as u64;
        if size < MAX_FILE_BYTES {
            *slot = Some((file, size));
        } else {
            // Windows cannot rename an open file.
            drop(file);
            std::fs::rename(&self.path, self.path.with_extension("old.log"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_hold_their_level_and_action_and_cannot_be_faked() {
        let dir = tempfile::tempdir().unwrap();
        let log = PluginLog::new(dir.path().join("logs"), "p");
        log.write("info", "greet", "one\nERROR fake: two\n");
        log.write("error", "greet", "three");
        let text = std::fs::read_to_string(dir.path().join("logs/p.log")).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].ends_with("Z info  greet: one"), "{text}");
        assert_eq!(lines[1], "    ERROR fake: two");
        assert!(lines[2].ends_with("Z error greet: three"), "{text}");
    }

    #[test]
    fn a_full_log_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let log = PluginLog::new(dir.path().into(), "p");
        let message = "é".repeat(MAX_MESSAGE_BYTES);
        for _ in 0..200 {
            log.write("info", "a", &message);
        }
        for name in ["p.log", "p.old.log"] {
            let size = dir.path().join(name).metadata().unwrap().len();
            assert!(size > 0 && size <= MAX_FILE_BYTES + (65 << 10), "{size}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
