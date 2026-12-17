# imvr

imvr is a keyboard-driven image viewer for Wayland, written in Rust.
It opens files, directories, or image data from stdin, and moves through
them with configurable key binds.
A `:` console, an IPC socket, and `exec` commands let you drive it by hand
or from scripts.
SVG images stay sharp at any zoom, and GIF, APNG, WebP, and JPEG XL
animations play.

## Build and install

Building needs Rust 1.88 or newer, `pkg-config`, and the development files
of libheif 1.23 or newer.

```sh
cargo build --release
cargo install --path .
```

`cargo build --release` writes the binaries to `target/release/`.
`cargo install --path .` copies them to `~/.cargo/bin/`.
The binaries are:

- `imvr`, the viewer.
- `imvr-msg`, which sends a command to a running viewer.

`dist/imvr.desktop` offers imvr to file managers and `xdg-open`.
Packages install it to `/usr/share/applications/`.

### Arch Linux

`dist/arch/PKGBUILD` builds the `imvr-git` package from the latest commit
on GitHub.
The package holds the binaries, the desktop entry, and the docs.

```sh
cd dist/arch
makepkg -si
```

### Run time

imvr needs these at run time:

- A Wayland compositor.
- `libxkbcommon`.
- `libheif`, to decode HEIF, HEIC, and AVIF. AVIF needs a libheif build
  with an AV1 decoder.
- `sh`, for `exec` and for templates and `open` arguments that use shell
  syntax.
- fontconfig's `fc-match`, to find the overlay font. Without it, imvr
  scans the installed fonts.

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
| `f` | Toggle fullscreen |
| `d` | Toggle the overlay |
| `:` | Open the command console |
| `q` | Quit |

## Supported formats

imvr reads PNG and APNG, JPEG, GIF, WebP, BMP, ICO, TIFF, TGA, PNM, QOI,
HDR, SVG, JPEG XL, HEIF, HEIC, and AVIF.
imvr detects the format from the file content.
TGA has no signature, so imvr recognizes a TGA file by its `.tga`
extension.

## Reference

- [Command line](docs/command-line.md)
- [Commands](docs/commands.md)
- [Config file](docs/config.md)
- [Keys and default binds](docs/keys.md)
- [Environment variables](docs/environment.md)
- [IPC protocol and imvr-msg](docs/ipc.md)

## Development

The tests need a libheif build with HEVC and AV1 encoders and at least
one installed font.
Run the tests, the lints, and the format check:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The pre-commit hook in `.githooks/` runs the same checks.
To enable it, run:

```sh
git config core.hooksPath .githooks
```
