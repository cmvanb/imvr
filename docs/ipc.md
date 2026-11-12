# IPC protocol and imvr-msg

Each running imvr accepts commands from other processes over a Unix
socket. This page mirrors `src/ipc.rs` and `src/bin/imvr-msg.rs`.

## Socket

The socket path for the viewer with process id `PID`:

```text
$XDG_RUNTIME_DIR/imvr-PID.sock
```

Without `XDG_RUNTIME_DIR`, the path is `/tmp/imvr-PID.sock`. An empty
`XDG_RUNTIME_DIR` gives `/imvr-PID.sock`.

- imvr creates the socket at startup and removes it at exit.
- imvr replaces a socket file that no server answers on.
- If another live server answers on the path, imvr logs
  `Another instance already listens on <path>`, leaves that socket alone,
  and runs without IPC.
- If imvr fails to create the socket, it logs `Failed to bind <path>` and
  runs without IPC.

## Wire format

- A client connects and writes UTF-8 text.
- Each line, ended by `\n`, is one command. Two commands in one write are
  two commands.
- imvr removes trailing whitespace, so `\r\n` line ends work.
- imvr skips blank lines.
- Bytes that are not UTF-8 become U+FFFD.
- Text after the last `\n` is a command when the client closes the
  connection.
- One connection can send any number of commands.
- imvr sends no reply.

Each client gets its own reader thread, so an idle client does not block
other clients. imvr runs the commands on its event loop, in the order each
connection sends them. The commands are those of the console and binds,
with aliases. See [Commands](commands.md).

## imvr-msg

### Synopsis

```text
imvr-msg <pid> <command>...
```

`imvr-msg` joins the command arguments with single spaces, adds `\n`, and
writes the result to the socket of process `pid`. The command parser then
splits the text again. Quote the command for the shell, and put quotes
meant for imvr inside:

```sh
imvr-msg "$imvr_pid" open "'my photo.png'"
```

### Exit status and messages

| Case | Output on stderr | Status |
| --- | --- | --- |
| Command sent | none | 0 |
| Fewer than two arguments | `Usage: <program> <pid> <command>` | 0 |
| `pid` is not a number | `Invalid pid: <pid>: <reason>` | 1 |
| No socket for `pid` | `Failed to connect: <reason>` | 1 |
| Command longer than 4094 bytes | `Command cannot be longer than 4094 bytes` | 1 |
| Write to the socket fails | `Failed to write: <reason>` | 1 |

The 4094-byte limit leaves room in a 4096-byte buffer for the newline and
a terminating zero byte.

`exec` commands get the viewer's process id in `$imvr_pid`. See
[Environment variables](environment.md).
