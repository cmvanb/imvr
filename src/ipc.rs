//! The IPC socket, which accepts commands from other processes.

use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, thread};

use calloop::channel::{self, Channel, Sender};

/// Errors from binding the IPC socket or sending a command to it.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// The socket could not be created at `path`.
    #[error("failed to bind {}", path.display())]
    Bind { path: PathBuf, source: io::Error },
    /// Another live server already listens at `path`.
    #[error("another instance already listens on {}", path.display())]
    InUse { path: PathBuf },
    /// The server thread could not be started.
    #[error("failed to start IPC thread")]
    Spawn(#[source] io::Error),
    /// No server accepted the connection at `path`.
    #[error("failed to connect to {}", path.display())]
    Connect { path: PathBuf, source: io::Error },
    /// The command could not be written to the socket.
    #[error("failed to write")]
    Write(#[source] io::Error),
}

/// Returns the socket path of the imvr instance with process id
/// `pid`: `$XDG_RUNTIME_DIR/imvr-$PID.sock`, or `/tmp/imvr-$PID.sock` when
/// `XDG_RUNTIME_DIR` is unset or empty.
pub fn socket_path(pid: u32) -> PathBuf {
    socket_path_in(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), pid)
}

fn socket_path_in(runtime_dir: Option<&OsStr>, pid: u32) -> PathBuf {
    let dir = runtime_dir
        .filter(|dir| !dir.is_empty())
        .unwrap_or(OsStr::new("/tmp"));
    Path::new(dir).join(format!("imvr-{pid}.sock"))
}

/// A listening IPC socket. Commands from clients arrive on the
/// [`Channel`] returned by [`Server::bind`]. Dropping the server removes
/// the socket file and stops accepting clients.
#[derive(Debug)]
pub struct Server {
    path: PathBuf,
    stopped: Arc<AtomicBool>,
}

impl Server {
    /// Binds the socket at `path`, usually [`socket_path`] of the current
    /// process, and returns the server with a calloop channel that yields
    /// each received command with trailing whitespace removed.
    pub fn bind(path: &Path) -> Result<(Server, Channel<String>), IpcError> {
        let listener = bind_listener(path)?;
        let (sender, channel) = channel::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let thread_stopped = Arc::clone(&stopped);
        thread::Builder::new()
            .name("imvr-ipc".into())
            .spawn(move || accept_clients(&listener, &sender, &thread_stopped))
            .map_err(IpcError::Spawn)?;
        Ok((
            Server {
                path: path.to_path_buf(),
                stopped,
            },
            channel,
        ))
    }
}

fn bind_listener(path: &Path) -> Result<UnixListener, IpcError> {
    let bind_error = |source| IpcError::Bind {
        path: path.to_path_buf(),
        source,
    };
    match UnixListener::bind(path) {
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
            if UnixStream::connect(path).is_ok() {
                return Err(IpcError::InUse {
                    path: path.to_path_buf(),
                });
            }
            fs::remove_file(path).map_err(bind_error)?;
            UnixListener::bind(path).map_err(bind_error)
        }
        result => result.map_err(bind_error),
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Wake the blocking accept so the thread sees the flag and closes
        // the listener.
        let _ = UnixStream::connect(&self.path);
        let _ = fs::remove_file(&self.path);
    }
}

fn accept_clients(listener: &UnixListener, sender: &Sender<String>, stopped: &AtomicBool) {
    for stream in listener.incoming() {
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else { continue };
        let sender = sender.clone();
        // A thread per client so an idle client cannot block others.
        let _ = thread::Builder::new()
            .name("imvr-ipc-client".into())
            .spawn(move || read_commands(stream, &sender));
    }
}

fn read_commands(stream: UnixStream, sender: &Sender<String>) {
    for line in BufReader::new(stream).split(b'\n') {
        let Ok(line) = line else { return };
        let line = String::from_utf8_lossy(&line);
        let command = line.trim_end();
        if command.is_empty() {
            continue;
        }
        if sender.send(command.to_owned()).is_err() {
            return;
        }
    }
}

/// Sends `command` to the server listening at `path`, terminated by a
/// newline.
pub fn send(path: &Path, command: &str) -> Result<(), IpcError> {
    let mut stream = UnixStream::connect(path).map_err(|source| IpcError::Connect {
        path: path.to_path_buf(),
        source,
    })?;
    stream
        .write_all(format!("{command}\n").as_bytes())
        .map_err(IpcError::Write)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    fn recv(channel: &Channel<String>) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match channel.try_recv() {
                Ok(command) => return command,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                Err(err) => panic!("no command received: {err}"),
            }
        }
    }

    fn bind_in_tempdir() -> (tempfile::TempDir, PathBuf, Server, Channel<String>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imvr-1.sock");
        let (server, channel) = Server::bind(&path).unwrap();
        (dir, path, server, channel)
    }

    #[test]
    fn socket_path_lives_in_runtime_dir() {
        assert_eq!(
            socket_path_in(Some(OsStr::new("/run/user/1000")), 4242),
            PathBuf::from("/run/user/1000/imvr-4242.sock")
        );
    }

    #[test]
    fn socket_path_falls_back_to_tmp_when_runtime_dir_is_unset_or_empty() {
        for runtime_dir in [None, Some(OsStr::new(""))] {
            assert_eq!(
                socket_path_in(runtime_dir, 7),
                PathBuf::from("/tmp/imvr-7.sock")
            );
        }
    }

    #[test]
    fn server_yields_command_sent_by_client() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        send(&path, "goto 3").unwrap();
        assert_eq!(recv(&channel), "goto 3");
    }

    #[test]
    fn server_yields_each_line_of_one_connection_in_order() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        let mut stream = UnixStream::connect(&path).unwrap();
        stream.write_all(b"next\nprev 2\r\nzoom 10  \n").unwrap();
        stream.write_all(b"quit").unwrap();
        drop(stream);
        assert_eq!(recv(&channel), "next");
        assert_eq!(recv(&channel), "prev 2");
        assert_eq!(recv(&channel), "zoom 10");
        assert_eq!(recv(&channel), "quit");
    }

    #[test]
    fn server_yields_commands_from_successive_connections_in_order() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        for command in ["next", "prev", "goto 1"] {
            send(&path, command).unwrap();
            assert_eq!(recv(&channel), command);
        }
    }

    #[test]
    fn idle_connection_does_not_block_other_clients() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        let mut idle = UnixStream::connect(&path).unwrap();
        send(&path, "next").unwrap();
        assert_eq!(recv(&channel), "next");
        idle.write_all(b"prev\n").unwrap();
        assert_eq!(recv(&channel), "prev");
    }

    #[test]
    fn channel_delivers_commands_to_calloop_event_loop() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        let mut event_loop = calloop::EventLoop::<Vec<String>>::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(channel, |event, _, received| {
                if let channel::Event::Msg(command) = event {
                    received.push(command);
                }
            })
            .unwrap();

        send(&path, "next").unwrap();
        send(&path, "prev").unwrap();
        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while received.len() < 2 && Instant::now() < deadline {
            event_loop
                .dispatch(Duration::from_millis(100), &mut received)
                .unwrap();
        }
        received.sort();
        assert_eq!(received, ["next", "prev"]);
    }

    #[test]
    fn server_skips_blank_lines() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        let mut stream = UnixStream::connect(&path).unwrap();
        stream.write_all(b"\n  \nnext\n").unwrap();
        drop(stream);
        assert_eq!(recv(&channel), "next");
    }

    #[test]
    fn server_keeps_connection_after_invalid_utf8() {
        let (_dir, path, _server, channel) = bind_in_tempdir();
        let mut stream = UnixStream::connect(&path).unwrap();
        stream.write_all(b"open \xff.png\nnext\n").unwrap();
        drop(stream);
        assert_eq!(recv(&channel), "open \u{fffd}.png");
        assert_eq!(recv(&channel), "next");
    }

    #[test]
    fn bind_replaces_stale_socket_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imvr-1.sock");
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        // A process forked by a concurrent test holds a copy of the listener
        // until it calls exec, so wait until the socket is really dead.
        let deadline = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(&path).is_ok() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }

        let (_server, channel) = Server::bind(&path).unwrap();
        send(&path, "next").unwrap();
        assert_eq!(recv(&channel), "next");
    }

    #[test]
    fn bind_leaves_live_socket_to_its_server() {
        let (_dir, path, _server, channel) = bind_in_tempdir();

        let err = Server::bind(&path).unwrap_err();
        assert!(matches!(err, IpcError::InUse { .. }), "{err:?}");
        send(&path, "next").unwrap();
        assert_eq!(recv(&channel), "next");
    }

    #[test]
    fn send_writes_command_and_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imvr-1.sock");
        let listener = UnixListener::bind(&path).unwrap();
        send(&path, "open a b").unwrap();
        let mut bytes = Vec::new();
        listener
            .accept()
            .unwrap()
            .0
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"open a b\n");
    }

    #[test]
    fn send_without_server_fails_to_connect_naming_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imvr-1.sock");
        let err = send(&path, "next").unwrap_err();
        assert!(matches!(err, IpcError::Connect { .. }), "{err:?}");
        assert_eq!(
            err.to_string(),
            format!("failed to connect to {}", path.display())
        );
    }

    #[test]
    fn dropping_server_removes_socket_file() {
        let (_dir, path, server, _channel) = bind_in_tempdir();
        assert!(path.exists());
        drop(server);
        assert!(!path.exists());
    }
}
