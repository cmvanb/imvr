# IPC protocol and imvr-msg

Each running imvr accepts commands from other processes over a Unix
socket. The socket path and the wire format are imv's, so `imv-msg` can
drive imvr and `imvr-msg` can drive imv. This page mirrors `src/ipc.rs`
and `src/bin/imvr-msg.rs`.

## Socket

The socket path for the viewer with process id `PID`:

```text
$XDG_RUNTIME_DIR/imv-PID.sock
```

Without `XDG_RUNTIME_DIR`, the path is `/tmp/imv-PID.sock`. An empty
`XDG_RUNTIME_DIR` gives `/imv-PID.sock`, as in imv.

- imvr creates the socket at startup and removes it at exit.
- A socket file that no server answers on is replaced.
- If another live server answers on the path, imvr logs
  `Another instance already listens on <path>`, leaves that socket alone,
  and runs without IPC.
- If the socket cannot be created, imvr logs `Failed to bind <path>` and
  runs without IPC.

## Wire format

- A client connects and writes UTF-8 text.
- Each line, ended by `\n`, is one command. Two commands in one write are
  two commands.
- imvr removes trailing whitespace, so `\r\n` line ends work.
- Blank lines are skipped.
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
imvr-msg "$imv_pid" open "'my photo.png'"
```

### Exit status and messages

| Case | Output on stderr | Status |
| --- | --- | --- |
| Command sent | none | 0 |
| Fewer than two arguments | `Usage: <program> <pid> <command>` | 0 |
| `pid` is not a number | `Invalid pid: <pid>: <reason>` | 1 |
| No socket for `pid` | `Failed to connect: <reason>` | 1 |
| Command longer than 4094 bytes | `Command cannot be longer than 4096` | 1 |
| Write to the socket fails | `Failed to write: <reason>` | 1 |

The usage status and the length limit match `imv-msg`. The limit comes
from `imv-msg`'s 4096-byte buffer, which also holds the newline and the
terminating zero.

`exec` commands get the viewer's process id in `$imv_pid`. See
[Environment variables](environment.md).
