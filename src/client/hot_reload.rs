#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};

pub(super) const HOT_RELOAD_ENV: &str = "NERDR_HOT_RELOAD";
#[cfg(unix)]
const HOT_RELOAD_CAPS_ENV: &str = "NERDR_HOT_RELOAD_CAPS";

pub(super) fn is_hot_reload_resume() -> bool {
    std::env::var_os(HOT_RELOAD_ENV).is_some()
}

#[cfg(unix)]
pub(super) fn cached_host_capabilities() -> Option<(bool, Option<bool>)> {
    let raw = std::env::var(HOT_RELOAD_CAPS_ENV).ok()?;
    let (esc, sgr) = raw.split_once(',')?;
    let escape_disambiguation = match esc {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let sgr_pixel_mouse = match sgr {
        "1" => Some(true),
        "0" => Some(false),
        "-" => None,
        _ => return None,
    };
    Some((escape_disambiguation, sgr_pixel_mouse))
}

#[cfg(unix)]
fn format_host_capabilities(escape_disambiguation: bool, sgr_pixel_mouse: Option<bool>) -> String {
    let esc = if escape_disambiguation { '1' } else { '0' };
    let sgr = match sgr_pixel_mouse {
        Some(true) => '1',
        Some(false) => '0',
        None => '-',
    };
    format!("{esc},{sgr}")
}

#[cfg(unix)]
pub(super) struct ClientPidRegistration {
    path: Option<PathBuf>,
}

#[cfg(unix)]
impl ClientPidRegistration {
    pub(super) fn register(socket_path: &Path) -> Self {
        let Some(base_dir) = socket_path.parent() else {
            return Self { path: None };
        };
        Self::register_in_dir(&base_dir.join("clients"), std::process::id())
    }

    fn register_in_dir(clients_dir: &Path, pid: u32) -> Self {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        if builder.create(clients_dir).is_err() {
            return Self { path: None };
        }
        let path = clients_dir.join(pid.to_string());
        let write_result = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path);
        match write_result {
            Ok(_) => Self { path: Some(path) },
            Err(_) => Self { path: None },
        }
    }

    pub(super) fn disarm_for_exec(&mut self) {
        self.path = None;
    }
}

#[cfg(unix)]
impl Drop for ClientPidRegistration {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(unix)]
pub(super) fn exec_hot_reload(
    exe: &Path,
    args: &[OsString],
    escape_disambiguation: bool,
    sgr_pixel_mouse: Option<bool>,
) -> io::Error {
    let caps = format_host_capabilities(escape_disambiguation, sgr_pixel_mouse);
    std::process::Command::new(exe)
        .args(args)
        .env(HOT_RELOAD_ENV, "1")
        .env(HOT_RELOAD_CAPS_ENV, caps)
        .exec()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn pid_registration_creates_and_removes_on_drop() {
        let dir =
            std::env::temp_dir().join(format!("herdr-hot-reload-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pid_file = dir.join("4242");
        {
            let _reg = ClientPidRegistration::register_in_dir(&dir, 4242);
            assert!(pid_file.is_file());
        }
        assert!(!pid_file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pid_registration_disarm_preserves_file_for_exec() {
        let dir = std::env::temp_dir().join(format!(
            "herdr-hot-reload-disarm-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let pid_file = dir.join("4343");
        {
            let mut reg = ClientPidRegistration::register_in_dir(&dir, 4343);
            assert!(pid_file.is_file());
            reg.disarm_for_exec();
        }
        assert!(pid_file.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
