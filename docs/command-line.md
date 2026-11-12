# Command line

This page describes the `imvr` command line as `src/cli.rs` and
`src/main.rs` parse it.
For `imvr-msg`, see [IPC protocol and imvr-msg](ipc.md).

## Synopsis

```text
imvr [-fdrxlhv] [-b background] [-c command] [-i app-id] [-n path|index]
     [-s none|shrink|full|crop] [-t seconds] [-u linear|nearest_neighbour]
     [-w title] [-W width] [-H height] [paths...]
```

## Parsing rules

- Options are single letters, parsed like `getopt` with the option string
  `frdxhvli:u:s:n:b:t:c:w:W:H:`.
- Flags cluster: `-fx` equals `-f -x`.
- A value can follow its option directly or as the next argument: `-t5`
  equals `-t 5`.
- `--` ends the options. Every later argument is a path.
- A long option such as `--help` is an unknown argument.
- An option overrides the matching `[options]` setting from the config
  file. An absent flag leaves the config value in place.

## Options

| Option | Value | Effect | Config option it overrides |
| --- | --- | --- | --- |
| `-h` | | Print help to stdout and exit with status 0. Parsing stops here. | |
| `-v` | | Print `Version: <version>` to stdout and exit with status 0. Parsing stops here. | |
| `-b` | `checks` or a hex color | Set the background: `checks` for a chequerboard, or six hex digits with an optional `#`. | `background` |
| `-c` | command | Run the command once the window is open, after the config file is applied. Repeat `-c` to run several commands in the given order. | |
| `-d` | | Start with the overlay visible. | `overlay` |
| `-f` | | Start fullscreen. | `fullscreen` |
| `-H` | integer | Initial window height. | `height` |
| `-i` | text | Wayland app id of the window. The default is `imvr`. | |
| `-l` | | At exit, print every open path to stdout, one per line. | `list_files_at_exit` |
| `-n` | path or index | Select this image first. See [Start image](#start-image). | |
| `-r` | | Load directories recursively. | `recursive` |
| `-s` | `none`, `shrink`, `full`, or `crop` | Scaling mode. | `scaling_mode` |
| `-t` | seconds | Slideshow duration per image. Decimals are allowed. A value that is not a number reads as 0, which disables the slideshow. | `slideshow_duration` |
| `-u` | `linear` or `nearest_neighbour` | Upscaling method. | `upscaling_method` |
| `-w` | text | Window title template. It expands like `title_text`. | `title_text` |
| `-W` | integer | Initial window width. | `width` |
| `-x` | | Exit when navigation wraps past either end of the list. | `loop_input` set to false |

The help text that `-h` prints:

```text
imvr 0.1.0
An image viewer for Wayland. See README.md and docs/ in the source for usage.

imvr [-fdrxlhv] [-b background] [-c command] [-i app-id] [-n path|index]
     [-s none|shrink|full|crop] [-t seconds] [-u linear|nearest_neighbour]
     [-w title] [-W width] [-H height] [paths...]
```

## Paths

Each positional argument is one of these:

- A file. imvr adds it whether or not it exists. imvr removes a path that
  fails to load from the list when it tries to show it.
- A directory. imvr adds every file directly inside it, sorted by name in
  byte order. With `-r` or `recursive`, imvr also descends into
  subdirectories and skips symlinks that loop back to a parent.
- `-`. imvr reads all of stdin as the data of one image.

With no path arguments, imvr reads paths from stdin, one per line, and adds
each one as it arrives. imvr skips empty lines and strips only the newline,
so other whitespace is part of the path.

imvr stores each existing file by its canonical path.
imvr detects the file format from the file content. A TGA file has no
signature, so imvr recognizes it by its `.tga` extension. TGA loads only
from a file.

While a file is shown, imvr checks its modification time once per second.
When the file changes, imvr reloads it and keeps the current view.

## Start image

`-n` selects the first image to show. imvr tries these matches in order:

1. An entry whose canonical path equals the canonical form of the value.
2. An entry whose file name equals the value.
3. A leading integer in the value, as a 1-based index. An index past the
   end selects the last image.

An index below 1, or a value that matches nothing, logs
`Invalid starting image: <value>` and leaves the first image selected.
When paths come from stdin, imvr retries the match as each path arrives.

## Startup order

1. Parse the command line.
2. Find and read the config file. See
   [Config file](config.md#where-imvr-looks-for-the-config-file).
3. Apply the options given on the command line over the config options.
4. Build the bind table: the default binds unless
   `suppress_default_binds` is set, then the `[binds]` entries.
5. Open the window and the IPC socket.
6. Select the `-n` image.
7. Run the `-c` commands in order.
8. Start the slideshow timer.

## Exit

`SIGINT`, `SIGTERM`, and `SIGHUP` stop imvr the same way `quit` does. imvr
removes its IPC socket and, with `-l`, prints the open paths.

| Status | Cause |
| --- | --- |
| 0 | Normal exit, `-h`, or `-v`. |
| 1 | An invalid command line, a config file error, an invalid or conflicting bind in the config file, `-` given twice, or a Wayland failure. |

## Errors

Command line errors print to stderr and exit with status 1.

| Message | Cause |
| --- | --- |
| `imvr: Unknown argument '<name>'. Aborting.` | An unknown short option, or any long option. `<name>` has no leading dashes. |
| `imvr: Missing value for '-<letter>'. Aborting.` | An option that takes a value is the last argument. |
| `imvr: Invalid scaling mode. Aborting.` | A `-s` value other than `none`, `shrink`, `full`, or `crop`. |
| `imvr: Invalid upscaling method. Aborting.` | A `-u` value other than `linear` or `nearest_neighbour`. |
| `imvr: Invalid background. Aborting.` | A `-b` value other than `checks` or six hex digits. |
| `imvr: Invalid initial width value. Aborting.` | A `-W` value that is not an integer. |
| `imvr: Invalid initial height value. Aborting.` | A `-H` value that is not an integer. |
| `imvr: Can't read image data from stdin twice` | `-` appears more than once. |
