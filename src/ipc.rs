//! The imv IPC socket, which accepts commands from other processes.

use std::ffi::OsStr;
use std::path::PathBuf;

/// Returns the socket path of the imv or imvr instance with process id
/// `pid`: `$XDG_RUNTIME_DIR/imv-$PID.sock`, or `/tmp/imv-$PID.sock` when
/// `XDG_RUNTIME_DIR` is unset.
pub fn socket_path(pid: u32) -> PathBuf {
    socket_path_in(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), pid)
}

fn socket_path_in(runtime_dir: Option<&OsStr>, pid: u32) -> PathBuf {
    // Concatenate like imv's snprintf so an empty XDG_RUNTIME_DIR yields
    // the same "/imv-$PID.sock" path.
    let mut path = runtime_dir.unwrap_or(OsStr::new("/tmp")).to_os_string();
    path.push(format!("/imv-{pid}.sock"));
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_path_lives_in_runtime_dir() {
        assert_eq!(
            socket_path_in(Some(OsStr::new("/run/user/1000")), 4242),
            PathBuf::from("/run/user/1000/imv-4242.sock")
        );
    }

    #[test]
    fn socket_path_falls_back_to_tmp() {
        assert_eq!(socket_path_in(None, 7), PathBuf::from("/tmp/imv-7.sock"));
    }
}
