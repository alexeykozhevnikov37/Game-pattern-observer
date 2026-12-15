//! The log file next to the program: panics, errors and library warnings.
//! The window is fullscreen and may have no console, so a crash would
//! otherwise leave nothing behind.

use std::backtrace::Backtrace;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::SystemTime;

use log::{Level, LevelFilter, Metadata, Record};

/// `life-gui.log`, beside the program.
pub fn default_path() -> PathBuf {
    std::env::current_exe()
        .unwrap_or_default()
        .with_file_name("life-gui.log")
}

/// Sends panics, and the warnings and errors of the `log` crate, to the file.
pub fn install(path: PathBuf) {
    hook_panics(path.clone());
    // Fails only if a logger is already set, which then stays.
    if log::set_boxed_logger(Box::new(FileLogger { path })).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
}

/// Adds a timestamped entry. A log that cannot be written is not worth
/// stopping the program for.
pub fn append(path: &Path, level: Level, text: &str) {
    let time = humantime::format_rfc3339_seconds(SystemTime::now());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{time} {level} {text}");
    }
}

struct FileLogger {
    path: PathBuf,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Warn || metadata.target().starts_with("life_gui")
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            append(&self.path, record.level(), &record.args().to_string());
        }
    }

    fn flush(&self) {}
}

/// Writes every panic, with its backtrace, before the hook there was.
fn hook_panics(path: PathBuf) {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let thread = thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let text = format!("thread '{name}' {info}\n{}", Backtrace::force_capture());
        append(&path, Level::Error, &text);
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::Log;

    #[test]
    fn warnings_and_errors_are_appended_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("life.log");
        let logger = FileLogger { path: path.clone() };
        for (level, text) in [
            (Level::Error, "broke"),
            (Level::Warn, "odd"),
            (Level::Info, "chatter"),
        ] {
            logger.log(
                &Record::builder()
                    .level(level)
                    .args(format_args!("{text}"))
                    .build(),
            );
        }
        let written = std::fs::read_to_string(path).unwrap();
        assert!(written.contains("ERROR broke\n"), "{written}");
        assert!(written.contains("WARN odd\n"), "{written}");
        assert!(!written.contains("chatter"), "{written}");
    }

    #[test]
    fn a_panic_on_any_thread_is_logged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("life.log");
        hook_panics(path.clone());
        let thread = std::thread::Builder::new().name("sim".into());
        let joined = thread.spawn(|| panic!("kaboom")).unwrap().join();
        assert!(joined.is_err());
        let written = std::fs::read_to_string(path).unwrap();
        assert!(written.contains("thread 'sim' panicked"), "{written}");
        assert!(written.contains("kaboom"), "{written}");
        assert!(written.contains("logfile.rs"), "{written}");
    }
}
