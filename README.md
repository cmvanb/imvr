# imvr

imvr is an image viewer for Wayland, written in Rust as a port of
[imv](https://sr.ht/~exec64/imv) 5.0.1. It reads imv's config file and
accepts imv's command-line options, commands, key binds, and IPC
commands. If you use imv on Wayland, your config, binds, and scripts carry
over. Some formats and behaviors differ: read
[Differences from imv](docs/explanation/differences-from-imv.md) before
you switch. If you are new to imv, imvr is a keyboard-driven viewer for
tiling compositors.

## Why it exists

imv is unmaintained upstream, and its Wayland key repeat can run away.
After a quick key tap while the viewer lagged, for example in fullscreen
on niri, imv kept repeating the key and flipped through every image at 25
per second until it was killed. imvr fixes the bug by design and has a
test that fails on imv and passes on imvr.
[The key repeat bug and its fix](docs/explanation/key-repeat.md) explains
the cause and the fix.

## Build and install

You need Rust 1.88 or newer.

```sh
cargo build --release
cargo install --path .
```

`cargo build --release` puts the binaries in `target/release/`.
`cargo install --path .` copies them to `~/.cargo/bin/`. The binaries
are:

- `imvr`, the viewer.
- `imvr-msg`, which sends a command to a running viewer.

To run, imvr needs:

- a Wayland compositor. imvr has no X11 support.
- `libxkbcommon`.
- `sh`, for `exec` and for templates that use shell syntax.
- fontconfig's `fc-match`, to find the overlay font. Without it, imvr
  scans the installed fonts instead.

## Quick start

```sh
imvr ~/Pictures
```

| Key | Action |
| --- | --- |
| `Right`, `Left` | Next and previous image |
| `i`, `o` | Zoom in and out |
| `h`, `j`, `k`, `l` | Pan |
| `r` | Reset the view |
| `f` | Fullscreen |
| `d` | Overlay |
| `:` | Command console |
| `q` | Quit |

For a guided first session, read the [tutorial](docs/tutorial.md).

## Documentation

Tutorial:

- [Your first session with imvr](docs/tutorial.md)

How-to guides:

- [How to migrate from imv](docs/how-to/migrate-from-imv.md)
- [How to customize key binds and aliases](docs/how-to/customize-binds.md)
- [How to script imvr with imvr-msg and exec](docs/how-to/script-with-imvr-msg.md)
- [How to run a slideshow](docs/how-to/run-a-slideshow.md)
- [How to run the tests](docs/how-to/run-the-tests.md)

Reference:

- [Command line](docs/reference/command-line.md)
- [Commands](docs/reference/commands.md)
- [Config file](docs/reference/config.md)
- [Keys and default binds](docs/reference/keys.md)
- [Environment variables](docs/reference/environment.md)
- [IPC protocol and imvr-msg](docs/reference/ipc.md)

Explanation:

- [The key repeat bug and its fix](docs/explanation/key-repeat.md)
- [Architecture](docs/explanation/architecture.md)
- [Differences from imv](docs/explanation/differences-from-imv.md)

## License

imvr is published under the MIT license. See [LICENSE](LICENSE).

imvr is a port of imv, written by Harry Jeffery and the imv contributors,
and keeps imv's copyright notice.
